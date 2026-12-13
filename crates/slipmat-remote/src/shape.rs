// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a Shortcut receives: flat rows, ordered choices, a sentence to speak,
//! and vCards for a list with pictures.
//!
//! Shortcuts parses JSON into dictionaries, and a list of dictionaries is not
//! something "Choose from List" shows well. So every list also carries
//! `choices`, label → id, which it does show — in order, which is why that map
//! is serialised by hand rather than through `serde_json::Map`, whose default
//! is sorted.

use std::collections::HashSet;

use serde::Serialize;
use serde::ser::SerializeMap;
use serde_json::{Value, json};
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{PageKind, QueueItem, Snapshot, Stage};
use slipmat_core::music::types::Artwork;
use slipmat_core::player::protocol::RepeatMode;

/// What a list row's picture is drawn at on the phone.
pub const ART: u32 = 300;
/// The vCard photo: small, because a page of 25 travels as one text body.
pub const THUMB: u32 = 120;

#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub kind: &'static str,
    /// What `/v1/play/pick` takes: a song's catalog id, or the page's id.
    /// `None` for a song that cannot be streamed.
    pub id: Option<String>,
    pub title: String,
    pub artist: String,
    pub subtitle: String,
    pub label: String,
    pub artwork_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u64>,
    #[serde(skip)]
    pub page: Option<(PageKind, String)>,
    #[serde(skip)]
    pub artwork: Option<Artwork>,
}

impl Row {
    pub fn from_entry(entry: &Entry) -> Self {
        let (kind, id, title, artist, subtitle, label, duration_s) = match entry {
            Entry::Song(t) => (
                "song",
                t.catalog_id.clone(),
                t.title.clone(),
                t.artist.clone(),
                join(&t.artist, &t.album),
                format!("{} — {}", t.title, t.artist),
                Some(t.duration_ms / 1000),
            ),
            Entry::Album(a) => (
                "album",
                Some(a.id.clone()),
                a.name.clone(),
                a.artist.clone(),
                join(&a.artist, &a.year),
                format!("{}（專輯）— {}", a.name, a.artist),
                None,
            ),
            Entry::Artist(a) => (
                "artist",
                Some(a.id.clone()),
                a.name.clone(),
                a.name.clone(),
                a.genres.clone(),
                format!("{}（歌手）", a.name),
                None,
            ),
            Entry::Playlist(p) => (
                "playlist",
                Some(p.id.clone()),
                p.name.clone(),
                p.curator.clone(),
                p.curator.clone(),
                format!("{}（歌單）", p.name),
                None,
            ),
        };
        Self {
            kind,
            id,
            title,
            artist,
            subtitle,
            label,
            artwork_url: entry.artwork().map(|art| art.url(ART)),
            duration_s,
            page: entry.page_target(),
            artwork: entry.artwork().cloned(),
        }
    }

    pub fn is_song(&self) -> bool {
        self.kind == "song"
    }
}

fn join(a: &str, b: &str) -> String {
    match (a.is_empty(), b.is_empty()) {
        (false, false) => format!("{a} · {b}"),
        (true, _) => b.to_owned(),
        (_, true) => a.to_owned(),
    }
}

/// An ordered map: label → value.
pub struct Choices(Vec<(String, Value)>);

impl Serialize for Choices {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for (label, value) in &self.0 {
            map.serialize_entry(label, value)?;
        }
        map.end()
    }
}

impl Choices {
    /// Keys must be unique, and two songs can share a title and an artist.
    pub fn new(pairs: impl IntoIterator<Item = (String, Value)>) -> Self {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (label, value) in pairs {
            let mut key = label.clone();
            let mut n = 2;
            while !seen.insert(key.clone()) {
                key = format!("{label} ({n})");
                n += 1;
            }
            out.push((key, value));
        }
        Self(out)
    }

    pub fn of_rows(rows: &[Row]) -> Self {
        Self::new(
            rows.iter()
                .filter_map(|r| Some((r.label.clone(), Value::from(r.id.clone()?)))),
        )
    }
}

#[derive(Serialize)]
pub struct Listing {
    pub ok: bool,
    pub speech: String,
    pub count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub more: Option<bool>,
    pub results: Vec<Row>,
    pub choices: Choices,
}

impl Listing {
    pub fn new(rows: Vec<Row>, speech: String, more: Option<bool>) -> Self {
        Self {
            ok: true,
            speech,
            count: rows.len(),
            more,
            choices: Choices::of_rows(&rows),
            results: rows,
        }
    }
}

pub fn repeat_word(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::None => "off",
        RepeatMode::One => "one",
        RepeatMode::All => "all",
    }
}

fn repeat_speech(mode: RepeatMode) -> &'static str {
    match mode {
        RepeatMode::None => "關",
        RepeatMode::One => "單曲",
        RepeatMode::All => "全部",
    }
}

pub fn on_off(on: bool) -> &'static str {
    if on { "開" } else { "關" }
}

pub fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn stage_word(stage: &Stage) -> &'static str {
    match stage {
        Stage::Connecting => "connecting",
        Stage::Ready => "ready",
        Stage::SignedOut => "signedOut",
        Stage::Broken { .. } => "broken",
    }
}

/// "周杰倫的晴天", or just the title when there is no artist.
pub fn track_words(title: &str, artist: &str) -> String {
    if artist.is_empty() {
        title.to_owned()
    } else {
        format!("{artist}的{title}")
    }
}

pub fn status_speech(s: &Snapshot, stage: &Stage, place: Option<(usize, usize)>) -> String {
    match stage {
        Stage::Connecting => return "Slipmat 還在啟動".into(),
        Stage::SignedOut => return "Slipmat 還沒登入 Apple Music".into(),
        Stage::Broken { detail } => return format!("Slipmat 出了問題：{detail}"),
        Stage::Ready => {}
    }
    if s.title.is_empty() {
        return "目前沒有在播放".into();
    }
    let what = track_words(&s.title, &s.artist);
    let mut said = if s.busy {
        format!("正在載入{what}")
    } else if s.playing {
        format!("正在播放{what}")
    } else {
        format!("已暫停，{what}")
    };
    if let Some((n, total)) = place {
        said.push_str(&format!("，第 {n} 首，共 {total} 首"));
    }
    said
}

pub fn status(
    s: &Snapshot,
    stage: &Stage,
    place: Option<(usize, usize)>,
    artwork_url: Option<String>,
) -> Value {
    let position = s.position_ms / 1000;
    let duration = s.duration_ms / 1000;
    json!({
        "ok": true,
        "speech": status_speech(s, stage, place),
        "stage": stage_word(stage),
        "playing": s.playing,
        "busy": s.busy,
        "track_id": s.track_id,
        "title": s.title,
        "artist": s.artist,
        "album": s.album,
        "position_s": position,
        "duration_s": duration,
        "progress": format!("{} / {}", clock(position), clock(duration)),
        "volume_percent": (s.volume * 100.0).round() as u32,
        "shuffle": s.shuffle,
        "repeat": repeat_word(s.repeat),
        "autoplay": s.autoplay,
        "quality": s.quality,
        "quality_codec": s.quality_codec,
        "quality_kbps": s.quality_kbps,
        "queue_position": place.map(|p| p.0),
        "queue_length": place.map(|p| p.1),
        "artwork_url": artwork_url,
    })
}

pub fn mode_speech(s: &Snapshot) -> String {
    format!(
        "隨機播放{}，重複{}，自動播放{}",
        on_off(s.shuffle),
        repeat_speech(s.repeat),
        on_off(s.autoplay)
    )
}

#[derive(Serialize)]
pub struct QueueListing {
    pub ok: bool,
    pub speech: String,
    pub position: usize,
    pub count: usize,
    pub items: Vec<Value>,
    /// label → index, for `/v1/queue/jump`.
    pub choices: Choices,
}

impl QueueListing {
    pub fn new(items: &[QueueItem], position: usize) -> Self {
        let rows: Vec<Value> = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                json!({
                    "index": index,
                    "current": index == position,
                    "title": item.title,
                    "artist": item.artist,
                    "album": item.album,
                    "duration_s": item.duration_ms / 1000,
                    "label": queue_label(index, position, item),
                })
            })
            .collect();
        let speech = if items.is_empty() {
            "佇列是空的".into()
        } else {
            format!("佇列共 {} 首，正在第 {} 首", items.len(), position + 1)
        };
        Self {
            ok: true,
            speech,
            position,
            count: items.len(),
            choices: Choices::new(
                items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| (queue_label(i, position, item), Value::from(i))),
            ),
            items: rows,
        }
    }
}

fn queue_label(index: usize, position: usize, item: &QueueItem) -> String {
    let mark = if index == position { "▶ " } else { "" };
    format!("{mark}{}. {} — {}", index + 1, item.title, item.artist)
}

/// A vCard per row: name the title, company the subtitle, photo the cover,
/// note the id — which is what a Shortcut reads back after the pick.
pub fn vcards(rows: &[Row], photos: &[Option<String>]) -> String {
    let mut out = String::new();
    for (row, photo) in rows.iter().zip(photos) {
        let Some(id) = &row.id else { continue };
        out.push_str("BEGIN:VCARD\r\nVERSION:3.0\r\n");
        out.push_str(&format!("N:;{};;;\r\n", escape(&row.title)));
        out.push_str(&format!("FN:{}\r\n", escape(&row.title)));
        if !row.subtitle.is_empty() {
            out.push_str(&format!("ORG:{}\r\n", escape(&row.subtitle)));
        }
        out.push_str(&format!("NOTE:{}\r\n", escape(id)));
        if let Some(photo) = photo {
            out.push_str(&format!("PHOTO;ENCODING=b;TYPE=JPEG:{photo}\r\n"));
        }
        out.push_str("END:VCARD\r\n");
    }
    out
}

fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace(',', "\\,")
        .replace(';', "\\;")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_keep_their_order_and_their_duplicates() {
        let choices = Choices::new([
            ("晴天".to_string(), Value::from("1")),
            ("A".to_string(), Value::from("2")),
            ("晴天".to_string(), Value::from("3")),
        ]);
        let text = serde_json::to_string(&choices).unwrap();
        assert_eq!(text, r#"{"晴天":"1","A":"2","晴天 (2)":"3"}"#);
    }

    #[test]
    fn a_vcard_escapes_what_would_split_its_fields() {
        let row = Row {
            kind: "song",
            id: Some("42".into()),
            title: "One, Two; Three".into(),
            artist: String::new(),
            subtitle: String::new(),
            label: String::new(),
            artwork_url: None,
            duration_s: None,
            page: None,
            artwork: None,
        };
        let card = vcards(&[row], &[None]);
        assert!(card.contains("FN:One\\, Two\\; Three\r\n"));
        assert!(card.contains("NOTE:42\r\n"));
    }

    #[test]
    fn a_stopped_player_says_so() {
        let said = status_speech(&Snapshot::default(), &Stage::Ready, None);
        assert_eq!(said, "目前沒有在播放");
    }
}
