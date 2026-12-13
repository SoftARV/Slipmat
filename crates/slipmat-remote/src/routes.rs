// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The endpoints. Each one opens a daemon connection, sends intent, and waits
//! for the echo (rule 3, one hop further out): nothing here decides what the
//! player's state will be.
//!
//! **A failure is still a 200.** Shortcuts turns any other status into an
//! English error dialog and Siri into "something went wrong"; `ok: false` with
//! a `speech` lets the Shortcut say what actually happened.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::extract::{FromRequest, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use slipmat_core::ipc::{CatalogFilter, Event, PageKind, PlayMode, Request, Transport, View};
use slipmat_core::player::protocol::RepeatMode;

use crate::link::{Conn, Failure, NETWORK, PROMPT};
use crate::shape::{self, Listing, QueueListing, Row};

pub struct App {
    pub token: String,
    pub daemon: PathBuf,
    pub http: reqwest::Client,
    /// The last list a Shortcut was shown, so a pick can name one row of it
    /// and still play the whole list (never a single-track queue).
    pub last: Mutex<Vec<Row>>,
}

impl App {
    async fn connect(&self) -> Result<Conn, Failure> {
        Conn::open(&self.daemon).await
    }

    fn remember(&self, rows: &[Row]) {
        if let Ok(mut last) = self.last.lock() {
            *last = rows.to_vec();
        }
    }

    fn recall(&self) -> Vec<Row> {
        self.last.lock().map(|l| l.clone()).unwrap_or_default()
    }
}

type Shared = State<Arc<App>>;
type Answer = Result<Response, Failure>;

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        tracing::info!(code = self.code(), ?self, "request failed");
        Json(json!({
            "ok": false,
            "error": self.code(),
            "detail": self.detail(),
            "speech": self.speech(),
        }))
        .into_response()
    }
}

fn said(speech: impl Into<String>, extra: Value) -> Response {
    let mut body = json!({ "ok": true, "speech": speech.into() });
    if let (Some(body), Value::Object(extra)) = (body.as_object_mut(), extra) {
        body.extend(extra);
    }
    Json(body).into_response()
}

/// Arguments from a JSON body, or from the query string when the body is
/// empty — `POST /v1/queue/jump?index=3` is easier to build in Shortcuts.
pub struct Args<T>(T);

impl<S: Send + Sync, T: DeserializeOwned + Default> FromRequest<S> for Args<T> {
    type Rejection = Failure;

    async fn from_request(req: axum::extract::Request, state: &S) -> Result<Self, Failure> {
        let uri = req.uri().clone();
        let body = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|err| Failure::BadInput(err.to_string()))?;
        if !body.iter().all(u8::is_ascii_whitespace) {
            return serde_json::from_slice(&body)
                .map(Args)
                .map_err(|err| Failure::BadInput(err.to_string()));
        }
        match uri.query() {
            Some(_) => Query::<T>::try_from_uri(&uri)
                .map(|q| Args(q.0))
                .map_err(|err| Failure::BadInput(err.body_text())),
            None => Ok(Args(T::default())),
        }
    }
}

// ── What is playing ─────────────────────────────────────────────────────────

pub async fn status(State(app): Shared, headers: HeaderMap) -> Answer {
    let mut conn = app.connect().await?;
    let stage = conn.stage().await?;
    let place = queue_place(&mut conn).await?;
    let art = conn.snapshot.art_path.as_ref().map(|_| {
        let host = headers
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("localhost");
        let track = conn.snapshot.track_id.as_deref().unwrap_or("");
        format!("http://{host}/v1/artwork?t={track}")
    });
    Ok(Json(shape::status(&conn.snapshot, &stage, place, art)).into_response())
}

/// `(n, total)`, counted from one, or `None` with nothing queued.
async fn queue_place(conn: &mut Conn) -> Result<Option<(usize, usize)>, Failure> {
    conn.send(&Request::Queue).await?;
    let (len, position) = conn
        .wait(PROMPT, |event| match event {
            Event::Queue { items, position } => Some((items.len(), position)),
            _ => None,
        })
        .await?;
    Ok((len > 0).then_some((position + 1, len)))
}

pub async fn artwork(State(app): Shared) -> Answer {
    let conn = app.connect().await?;
    let path = conn
        .snapshot
        .art_path
        .ok_or_else(|| Failure::NotFound("目前歌曲的封面".into()))?;
    let read = path.clone();
    let bytes = tokio::task::spawn_blocking(move || std::fs::read(read))
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or_else(|| Failure::NotFound("目前歌曲的封面".into()))?;
    let kind = if path.ends_with(".png") {
        "image/png"
    } else {
        "image/jpeg"
    };
    Ok(([(header::CONTENT_TYPE, kind)], bytes).into_response())
}

// ── Transport ───────────────────────────────────────────────────────────────

const ECHO: Duration = Duration::from_secs(2);

/// Refuse rather than report a skip or a resume that moved nothing — Siri
/// saying "播放" with no title is worse than saying why.
async fn something_queued(conn: &mut Conn) -> Result<usize, Failure> {
    match queue_place(conn).await? {
        Some((_, len)) => Ok(len),
        None => Err(Failure::Idle),
    }
}

pub async fn play(State(app): Shared) -> Answer {
    let mut conn = app.connect().await?;
    something_queued(&mut conn).await?;
    conn.send(&Request::Transport(Transport::Play)).await?;
    let s = conn.settle(ECHO, |s| s.playing).await?;
    Ok(said(
        format!("繼續播放{}", shape::track_words(&s.title, &s.artist)),
        json!({ "playing": s.playing }),
    ))
}

/// How long a track may take to start before a pause is sent anyway.
const LOADING: Duration = Duration::from_secs(5);

/// A pause sent while a track is still loading is lost when it starts —
/// measured: paused 0.3s after a pick, audio began 1.1s later and played on.
/// So wait for it to start, then pause what is actually playing.
async fn after_loading(conn: &mut Conn) -> Result<(), Failure> {
    if conn.snapshot.busy {
        conn.settle(LOADING, |s| !s.busy).await?;
    }
    Ok(())
}

pub async fn pause(State(app): Shared) -> Answer {
    let mut conn = app.connect().await?;
    after_loading(&mut conn).await?;
    conn.send(&Request::Transport(Transport::Pause)).await?;
    let s = conn.settle(ECHO, |s| !s.playing && !s.busy).await?;
    Ok(said("已暫停", json!({ "playing": s.playing })))
}

pub async fn toggle(State(app): Shared) -> Answer {
    let mut conn = app.connect().await?;
    something_queued(&mut conn).await?;
    after_loading(&mut conn).await?;
    let was = conn.snapshot.playing;
    conn.send(&Request::Transport(Transport::PlayPause)).await?;
    let s = conn.settle(ECHO, |s| s.playing != was).await?;
    let speech = if s.playing {
        format!("繼續播放{}", shape::track_words(&s.title, &s.artist))
    } else {
        "已暫停".into()
    };
    Ok(said(speech, json!({ "playing": s.playing })))
}

pub async fn next(State(app): Shared) -> Answer {
    skip(app, Transport::Next, "下一首").await
}

pub async fn previous(State(app): Shared) -> Answer {
    skip(app, Transport::Previous, "上一首").await
}

async fn skip(app: Arc<App>, transport: Transport, word: &str) -> Answer {
    let mut conn = app.connect().await?;
    something_queued(&mut conn).await?;
    let before = conn.snapshot.track_id.clone();
    conn.send(&Request::Transport(transport)).await?;
    let s = conn.settle(ECHO, |s| s.track_id != before).await?;
    let speech = if s.track_id == before {
        // Previous past the first seconds restarts the track instead.
        format!("從頭播放{}", s.title)
    } else {
        format!("{word}：{}", shape::track_words(&s.title, &s.artist))
    };
    Ok(said(
        speech,
        json!({ "title": s.title, "artist": s.artist, "track_id": s.track_id }),
    ))
}

#[derive(Deserialize, Default)]
pub struct SeekArgs {
    seconds: u64,
}

pub async fn seek(State(app): Shared, Args(args): Args<SeekArgs>) -> Answer {
    let mut conn = app.connect().await?;
    conn.send(&Request::Transport(Transport::Seek {
        position_ms: args.seconds * 1000,
    }))
    .await?;
    Ok(said(
        format!("跳到 {}", shape::clock(args.seconds)),
        json!({}),
    ))
}

#[derive(Deserialize, Default)]
pub struct VolumeArgs {
    percent: Option<f64>,
    /// Relative, for "louder" and "quieter": `+10`, `-10`.
    change: Option<f64>,
}

pub async fn volume(State(app): Shared, Args(args): Args<VolumeArgs>) -> Answer {
    let mut conn = app.connect().await?;
    let now = conn.snapshot.volume * 100.0;
    let percent = match (args.percent, args.change) {
        (Some(p), _) => p,
        (None, Some(d)) => now + d,
        (None, None) => return Err(Failure::BadInput("percent 或 change 至少要一個".into())),
    }
    .clamp(0.0, 100.0)
    .round();
    conn.send(&Request::Transport(Transport::SetVolume {
        volume: percent / 100.0,
    }))
    .await?;
    Ok(said(
        format!("音量 {percent}%"),
        json!({ "volume_percent": percent as u32 }),
    ))
}

/// `true`, `false`, or a word: a Shortcut's Text field and Siri's dictation
/// both arrive as strings.
#[derive(Deserialize)]
#[serde(untagged)]
pub enum Flip {
    Set(bool),
    Word(String),
}

impl Flip {
    fn resolve(&self, now: bool) -> Result<bool, Failure> {
        match self {
            Self::Set(b) => Ok(*b),
            Self::Word(w) => match w.trim().to_lowercase().as_str() {
                "true" | "on" | "1" | "開" | "開啟" => Ok(true),
                "false" | "off" | "0" | "關" | "關閉" => Ok(false),
                "toggle" | "切換" => Ok(!now),
                other => Err(Failure::BadInput(format!("看不懂「{other}」"))),
            },
        }
    }
}

#[derive(Deserialize, Default)]
pub struct ModeArgs {
    shuffle: Option<Flip>,
    /// `off`, `one`, `all`, or `next` to step through them.
    repeat: Option<String>,
    autoplay: Option<Flip>,
}

fn parse_repeat(word: &str, now: RepeatMode) -> Result<RepeatMode, Failure> {
    Ok(match word.trim().to_lowercase().as_str() {
        "off" | "none" | "關" => RepeatMode::None,
        "one" | "單曲" => RepeatMode::One,
        "all" | "全部" => RepeatMode::All,
        "next" | "切換" => match now {
            RepeatMode::None => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::None,
        },
        other => return Err(Failure::BadInput(format!("看不懂重複模式「{other}」"))),
    })
}

pub async fn mode(State(app): Shared, Args(args): Args<ModeArgs>) -> Answer {
    let mut conn = app.connect().await?;
    let now = conn.snapshot.clone();
    let shuffle = args.shuffle.map(|f| f.resolve(now.shuffle)).transpose()?;
    let repeat = args
        .repeat
        .map(|w| parse_repeat(&w, now.repeat))
        .transpose()?;
    let autoplay = args.autoplay.map(|f| f.resolve(now.autoplay)).transpose()?;

    if let Some(shuffle) = shuffle {
        conn.send(&Request::Transport(Transport::SetShuffle { shuffle }))
            .await?;
    }
    if let Some(mode) = repeat {
        conn.send(&Request::Transport(Transport::SetRepeat { mode }))
            .await?;
    }
    if let Some(autoplay) = autoplay {
        conn.send(&Request::Transport(Transport::SetAutoplay { autoplay }))
            .await?;
    }
    let s = conn
        .settle(ECHO, |s| {
            shuffle.is_none_or(|v| s.shuffle == v)
                && repeat.is_none_or(|v| s.repeat == v)
                && autoplay.is_none_or(|v| s.autoplay == v)
        })
        .await?;
    Ok(said(
        shape::mode_speech(&s),
        json!({
            "shuffle": s.shuffle,
            "repeat": shape::repeat_word(s.repeat),
            "autoplay": s.autoplay,
        }),
    ))
}

// ── The queue ───────────────────────────────────────────────────────────────

pub async fn queue(State(app): Shared) -> Answer {
    let mut conn = app.connect().await?;
    conn.send(&Request::Queue).await?;
    let (items, position) = conn
        .wait(PROMPT, |event| match event {
            Event::Queue { items, position } => Some((items, position)),
            _ => None,
        })
        .await?;
    Ok(Json(QueueListing::new(&items, position)).into_response())
}

#[derive(Deserialize, Default)]
pub struct JumpArgs {
    index: usize,
}

pub async fn jump(State(app): Shared, Args(args): Args<JumpArgs>) -> Answer {
    let mut conn = app.connect().await?;
    let len = something_queued(&mut conn).await?;
    if args.index >= len {
        return Err(Failure::BadInput(format!(
            "佇列只有 {len} 首，index 要小於 {len}"
        )));
    }
    let before = conn.snapshot.track_id.clone();
    conn.send(&Request::JumpTo { index: args.index }).await?;
    let s = conn.settle(ECHO, |s| s.track_id != before).await?;
    Ok(said(
        format!("播放{}", shape::track_words(&s.title, &s.artist)),
        json!({ "title": s.title, "artist": s.artist }),
    ))
}

#[derive(Deserialize, Default)]
pub struct AddArgs {
    #[serde(default)]
    ids: Vec<String>,
    id: Option<String>,
    #[serde(default)]
    next: bool,
}

pub async fn add(State(app): Shared, Args(args): Args<AddArgs>) -> Answer {
    let mut ids = args.ids;
    ids.extend(args.id);
    if ids.is_empty() {
        return Err(Failure::BadInput("沒有指定要加入的歌曲".into()));
    }
    let mut conn = app.connect().await?;
    conn.ready().await?;
    let count = ids.len();
    conn.send(&Request::Enqueue {
        ids,
        next: args.next,
    })
    .await?;
    let speech = if args.next {
        format!("已插播 {count} 首到下一首")
    } else {
        format!("已加入 {count} 首到佇列最後")
    };
    Ok(said(speech, json!({ "added": count })))
}

#[derive(Deserialize, Default)]
pub struct QueuePlayArgs {
    #[serde(default)]
    ids: Vec<String>,
    #[serde(default)]
    index: usize,
    #[serde(default)]
    mode: Option<PlayMode>,
}

pub async fn queue_play(State(app): Shared, Args(args): Args<QueuePlayArgs>) -> Answer {
    if args.ids.is_empty() {
        return Err(Failure::BadInput("ids 是空的".into()));
    }
    let mut conn = app.connect().await?;
    conn.ready().await?;
    let s = start(
        &mut conn,
        args.ids,
        args.index,
        args.mode.unwrap_or(PlayMode::InOrder),
    )
    .await?;
    Ok(said(
        format!("播放{}", shape::track_words(&s.title, &s.artist)),
        json!({ "title": s.title, "artist": s.artist }),
    ))
}

// ── Finding music ───────────────────────────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct SearchArgs {
    #[serde(default)]
    q: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    offset: usize,
    /// `library` for your own library, anything else for all of Apple Music.
    #[serde(default)]
    scope: Option<String>,
    /// `vcard` for a list with covers.
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

fn parse_filter(word: Option<&str>) -> Result<CatalogFilter, Failure> {
    Ok(match word.map(str::trim).unwrap_or("") {
        "" | "all" | "全部" => CatalogFilter::All,
        "songs" | "song" | "歌曲" | "歌" => CatalogFilter::Songs,
        "albums" | "album" | "專輯" => CatalogFilter::Albums,
        "artists" | "artist" | "歌手" => CatalogFilter::Artists,
        "playlists" | "playlist" | "歌單" => CatalogFilter::Playlists,
        other => return Err(Failure::BadInput(format!("看不懂類型「{other}」"))),
    })
}

fn view_of(filter: CatalogFilter) -> View {
    match filter {
        CatalogFilter::All | CatalogFilter::Songs => View::Songs,
        CatalogFilter::Albums => View::Albums,
        CatalogFilter::Artists => View::Artists,
        CatalogFilter::Playlists => View::Playlists,
    }
}

pub async fn search(State(app): Shared, Query(args): Query<SearchArgs>) -> Answer {
    let q = args.q.trim().to_owned();
    if q.is_empty() {
        return Err(Failure::BadInput("q 是空的".into()));
    }
    let filter = parse_filter(args.kind.as_deref())?;
    let mut conn = app.connect().await?;

    let (rows, more) = if args.scope.as_deref() == Some("library") {
        let limit = args.limit.unwrap_or(50);
        let (rows, total) = browse(&mut conn, view_of(filter), &q, args.offset, limit).await?;
        (rows, args.offset + limit < total)
    } else {
        conn.ready().await?;
        find(&mut conn, &q, filter, args.offset).await?
    };

    app.remember(&rows);
    let speech = if rows.is_empty() {
        format!("找不到「{q}」")
    } else {
        format!("找到 {} 筆「{q}」的結果", rows.len())
    };
    respond_list(&app, rows, speech, Some(more), args.format.as_deref()).await
}

#[derive(Deserialize, Default)]
pub struct LibraryArgs {
    #[serde(default)]
    q: String,
    #[serde(default)]
    offset: usize,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    format: Option<String>,
}

pub async fn library(
    State(app): Shared,
    Path(view): Path<String>,
    Query(args): Query<LibraryArgs>,
) -> Answer {
    let view = view_of(parse_filter(Some(&view))?);
    let limit = args.limit.unwrap_or(50);
    let mut conn = app.connect().await?;
    let (rows, total) = browse(&mut conn, view, args.q.trim(), args.offset, limit).await?;
    app.remember(&rows);
    let speech = format!("資料庫裡有 {total} 筆，列出 {} 筆", rows.len());
    respond_list(
        &app,
        rows,
        speech,
        Some(args.offset + limit < total),
        args.format.as_deref(),
    )
    .await
}

#[derive(Deserialize, Default)]
pub struct FormatArgs {
    #[serde(default)]
    format: Option<String>,
}

pub async fn open(
    State(app): Shared,
    Path((kind, id)): Path<(String, String)>,
    Query(args): Query<FormatArgs>,
) -> Answer {
    let kind = parse_page(&kind)?;
    let mut conn = app.connect().await?;
    conn.ready().await?;
    let (header, rows) = open_page(&mut conn, kind, &id).await?;
    app.remember(&rows);
    let speech = format!("{}，共 {} 筆", header.title, rows.len());
    respond_list(&app, rows, speech, None, args.format.as_deref()).await
}

fn parse_page(word: &str) -> Result<PageKind, Failure> {
    serde_json::from_value(Value::from(word))
        .map_err(|_| Failure::BadInput(format!("看不懂頁面類型「{word}」")))
}

async fn find(
    conn: &mut Conn,
    q: &str,
    filter: CatalogFilter,
    offset: usize,
) -> Result<(Vec<Row>, bool), Failure> {
    conn.send(&Request::Search {
        query: q.to_owned(),
        filter,
        offset,
    })
    .await?;
    conn.wait(NETWORK, |event| match event {
        Event::Results {
            query,
            entries,
            offset: o,
            more,
        } if query == q && o == offset => {
            Some((entries.iter().map(Row::from_entry).collect(), more))
        }
        _ => None,
    })
    .await
}

async fn browse(
    conn: &mut Conn,
    view: View,
    q: &str,
    offset: usize,
    limit: usize,
) -> Result<(Vec<Row>, usize), Failure> {
    conn.send(&Request::Browse {
        view,
        query: q.to_owned(),
        offset,
        limit,
        sort: Default::default(),
        reverse: false,
    })
    .await?;
    conn.wait(PROMPT, |event| match event {
        Event::Rows {
            view: v,
            entries,
            total,
        } if v == view => Some((entries.iter().map(Row::from_entry).collect(), total)),
        _ => None,
    })
    .await
}

async fn open_page(conn: &mut Conn, kind: PageKind, id: &str) -> Result<(Row, Vec<Row>), Failure> {
    conn.send(&Request::Open {
        kind,
        id: id.to_owned(),
    })
    .await?;
    conn.wait(NETWORK, |event| match event {
        Event::Page {
            id: got,
            header,
            entries,
            ..
        } if got == id => Some((
            Row::from_entry(&header),
            entries.iter().map(Row::from_entry).collect(),
        )),
        _ => None,
    })
    .await
}

async fn respond_list(
    app: &App,
    rows: Vec<Row>,
    speech: String,
    more: Option<bool>,
    format: Option<&str>,
) -> Answer {
    if format == Some("vcard") {
        let photos = thumbnails(&app.http, &rows).await;
        let body = shape::vcards(&rows, &photos);
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/vcard; charset=utf-8")],
            body,
        )
            .into_response());
    }
    Ok(Json(Listing::new(rows, speech, more)).into_response())
}

/// Every row's cover, base64, fetched at once. Straight from Apple's CDN —
/// the URL is public and needs no token. A cover that does not arrive in time
/// is left out rather than holding the list back.
async fn thumbnails(http: &reqwest::Client, rows: &[Row]) -> Vec<Option<String>> {
    let mut jobs = tokio::task::JoinSet::new();
    for (i, row) in rows.iter().enumerate() {
        let Some(url) = row.artwork.as_ref().map(|a| a.url(shape::THUMB)) else {
            continue;
        };
        let http = http.clone();
        jobs.spawn(async move {
            let got = async {
                let resp = http.get(&url).send().await.ok()?.error_for_status().ok()?;
                let bytes = resp.bytes().await.ok()?;
                Some(base64::engine::general_purpose::STANDARD.encode(bytes))
            };
            (
                i,
                tokio::time::timeout(Duration::from_secs(3), got)
                    .await
                    .ok()
                    .flatten(),
            )
        });
    }
    let mut photos = vec![None; rows.len()];
    while let Some(Ok((i, photo))) = jobs.join_next().await {
        photos[i] = photo;
    }
    photos
}

// ── Playing what was found ──────────────────────────────────────────────────

/// Build the queue once, from the whole list, and wait to hear it started.
async fn start(
    conn: &mut Conn,
    ids: Vec<String>,
    index: usize,
    mode: PlayMode,
) -> Result<slipmat_core::ipc::Snapshot, Failure> {
    let before = conn.snapshot.track_id.clone();
    let wanted = ids.get(index).cloned();
    conn.send(&Request::Play {
        ids,
        index,
        start: mode,
    })
    .await?;
    conn.settle(Duration::from_secs(4), |s| {
        s.track_id != before && (mode == PlayMode::Shuffled || s.track_id == wanted)
    })
    .await
}

/// Play `rows` (songs only) from the one whose id is `from`.
async fn play_songs(
    conn: &mut Conn,
    rows: &[Row],
    from: Option<&str>,
    mode: PlayMode,
) -> Result<slipmat_core::ipc::Snapshot, Failure> {
    let ids: Vec<String> = rows
        .iter()
        .filter(|r| r.is_song())
        .filter_map(|r| r.id.clone())
        .collect();
    if ids.is_empty() {
        return Err(Failure::NotFound("可以播放的歌曲".into()));
    }
    let index = from
        .and_then(|from| ids.iter().position(|id| id == from))
        .unwrap_or(0);
    start(conn, ids, index, mode).await
}

/// An album or playlist from its first track; an artist as a shuffle of
/// their songs, since an artist's page is albums rather than tracks.
async fn play_collection(
    conn: &mut Conn,
    kind: PageKind,
    id: &str,
    shuffle: bool,
) -> Result<String, Failure> {
    let mode = if shuffle {
        PlayMode::Shuffled
    } else {
        PlayMode::InOrder
    };
    let (header, rows) = open_page(conn, kind, id).await?;
    match kind {
        PageKind::Artist | PageKind::LibraryArtist => {
            let (songs, _) = find(conn, &header.title, CatalogFilter::Songs, 0).await?;
            let theirs: Vec<Row> = songs
                .iter()
                .filter(|r| r.artist.contains(&header.title))
                .cloned()
                .collect();
            let songs = if theirs.is_empty() { songs } else { theirs };
            play_songs(conn, &songs, None, PlayMode::Shuffled).await?;
            Ok(format!("隨機播放{}的歌", header.title))
        }
        PageKind::Album | PageKind::LibraryAlbum => {
            play_songs(conn, &rows, None, mode).await?;
            Ok(format!("播放專輯{}", header.title))
        }
        PageKind::Playlist | PageKind::LibraryPlaylist => {
            play_songs(conn, &rows, None, mode).await?;
            Ok(format!("播放歌單{}", header.title))
        }
    }
}

#[derive(Deserialize, Default)]
pub struct PlaySearchArgs {
    #[serde(default)]
    q: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    shuffle: bool,
}

/// "專輯 范特西" → (Albums, "范特西"). Dictation is the only input Siri has,
/// so the kind has to be readable from the words themselves.
fn spoken_kind(q: &str) -> (Option<CatalogFilter>, &str) {
    for (word, filter) in [
        ("專輯", CatalogFilter::Albums),
        ("歌單", CatalogFilter::Playlists),
        ("歌手", CatalogFilter::Artists),
        ("歌曲", CatalogFilter::Songs),
    ] {
        if let Some(rest) = q.strip_prefix(word) {
            let rest = rest.trim_start_matches([' ', '　', '，', ',', '的']);
            if !rest.is_empty() {
                return (Some(filter), rest);
            }
        }
    }
    (None, q)
}

pub async fn play_search(State(app): Shared, Args(args): Args<PlaySearchArgs>) -> Answer {
    let typed = args
        .kind
        .as_deref()
        .map(|k| parse_filter(Some(k)))
        .transpose()?;
    let (spoken, q) = spoken_kind(args.q.trim());
    let filter = typed.or(spoken).unwrap_or(CatalogFilter::Songs);
    let filter = if filter == CatalogFilter::All {
        CatalogFilter::Songs
    } else {
        filter
    };
    if q.is_empty() {
        return Err(Failure::BadInput("要播什麼？q 是空的".into()));
    }

    let mut conn = app.connect().await?;
    conn.ready().await?;
    let (rows, _) = find(&mut conn, q, filter, 0).await?;
    app.remember(&rows);

    if filter == CatalogFilter::Songs {
        let first = rows
            .iter()
            .find(|r| r.is_song() && r.id.is_some())
            .ok_or_else(|| Failure::NotFound(q.to_owned()))?
            .clone();
        let mode = if args.shuffle {
            PlayMode::Shuffled
        } else {
            PlayMode::InOrder
        };
        play_songs(&mut conn, &rows, first.id.as_deref(), mode).await?;
        return Ok(said(
            format!("播放{}", shape::track_words(&first.title, &first.artist)),
            json!({ "title": first.title, "artist": first.artist }),
        ));
    }

    let (kind, id) = rows
        .iter()
        .find_map(|r| r.page.clone())
        .ok_or_else(|| Failure::NotFound(q.to_owned()))?;
    let speech = play_collection(&mut conn, kind, &id, args.shuffle).await?;
    Ok(said(speech, json!({})))
}

#[derive(Deserialize, Default)]
pub struct PickArgs {
    #[serde(default)]
    id: String,
    #[serde(default)]
    shuffle: bool,
}

/// Play one row of the last list shown — a song with the rest of its list
/// queued behind it, or an album, playlist or artist opened and played.
pub async fn pick(State(app): Shared, Args(args): Args<PickArgs>) -> Answer {
    let id = args.id.trim();
    let rows = app.recall();
    let row = rows
        .iter()
        .find(|r| r.id.as_deref() == Some(id))
        .cloned()
        .ok_or(Failure::Stale)?;

    let mut conn = app.connect().await?;
    conn.ready().await?;
    if row.is_song() {
        let mode = if args.shuffle {
            PlayMode::Shuffled
        } else {
            PlayMode::InOrder
        };
        play_songs(&mut conn, &rows, Some(id), mode).await?;
        return Ok(said(
            format!("播放{}", shape::track_words(&row.title, &row.artist)),
            json!({ "title": row.title, "artist": row.artist }),
        ));
    }
    let (kind, page_id) = row
        .page
        .ok_or_else(|| Failure::NotFound(row.title.clone()))?;
    let speech = play_collection(&mut conn, kind, &page_id, args.shuffle).await?;
    Ok(said(speech, json!({})))
}

#[derive(Deserialize, Default)]
pub struct CollectionArgs {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    shuffle: bool,
}

pub async fn play_collection_route(State(app): Shared, Args(args): Args<CollectionArgs>) -> Answer {
    let kind = parse_page(&args.kind)?;
    let mut conn = app.connect().await?;
    conn.ready().await?;
    let speech = play_collection(&mut conn, kind, &args.id, args.shuffle).await?;
    Ok(said(speech, json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_spoken_kind_is_read_off_the_front() {
        let (kind, q) = spoken_kind("專輯 范特西");
        assert_eq!(kind, Some(CatalogFilter::Albums));
        assert_eq!(q, "范特西");
        assert_eq!(spoken_kind("晴天"), (None, "晴天"));
        // The word alone is a song title, not an empty album search.
        assert_eq!(spoken_kind("專輯"), (None, "專輯"));
    }

    #[test]
    fn repeat_steps_round() {
        let mut mode = RepeatMode::None;
        for _ in 0..3 {
            mode = parse_repeat("next", mode).ok().unwrap_or(mode);
        }
        assert_eq!(mode, RepeatMode::None);
    }
}
