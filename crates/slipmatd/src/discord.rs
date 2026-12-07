// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! "Listening to" in Discord, from the daemon.
//!
//! **Here, not in a window.** The daemon is what plays, so it is the one place
//! that always knows what is playing — with every window closed, and without
//! two windows each telling Discord something slightly different.
//!
//! **Slipmat's own application id is built in**, so it works with nothing
//! configured; Discord requires one, and its name is what the activity is
//! shown as. `SLIPMAT_DISCORD_CLIENT_ID` or `~/.config/slipmat/discord-client-id`
//! replaces it with another — still one of your own: a borrowed id would put
//! somebody else's name on it. Either set to `off` turns presence off, since
//! it tells everyone on your friends list what you are listening to.
//!
//! The protocol is Discord's local IPC: a Unix socket, frames of
//! `[opcode u32 LE][length u32 LE][JSON]`, a handshake, then `SET_ACTIVITY`.
//! Discord limits activity updates to five per twenty seconds, so only what a
//! person would notice is sent: a new track, pause or play, a seek, a change
//! of quality or of place in the queue.
//!
//! A pause stays shown, saying so, rather than clearing the activity: a song
//! held for a moment is still what you are listening to.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;
use tokio::sync::watch;

/// How long to wait before trying Discord again when it is not running.
const RETRY: Duration = Duration::from_secs(20);
/// A reply slower than this means Discord is not answering this connection.
const REPLY: Duration = Duration::from_secs(5);
/// A seek moves the start time; drift smaller than this is the clock, not one.
const SEEK_MS: i64 = 3_000;

/// The application registered for Slipmat. Not a secret: every client that
/// shows a presence carries its id in the clear.
const CLIENT_ID: &str = "1577353801785155745";
/// What turns presence off, in place of an id.
const OFF: &str = "off";

const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;

/// What Discord is asked to show. `None` clears it — nothing on.
#[derive(Debug, Clone, PartialEq)]
pub struct Presence {
    pub track: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover: Option<String>,
    /// The song on music.apple.com, when it has a catalog id.
    pub link: Option<String>,
    /// Unix milliseconds: when the track would have started, and will end.
    /// Meaningless while paused, and neither sent nor compared then.
    pub start_ms: i64,
    pub end_ms: i64,
    pub paused: bool,
    /// What is streaming, as "ALAC · 936 kbps", when the player says.
    pub quality: Option<String>,
    /// The track's place in the queue, from 1, and the queue's length.
    pub place: Option<(usize, usize)>,
}

pub type Handle = watch::Sender<Option<Presence>>;

/// The application id to show the presence as, or `None` when it is off.
pub fn client_id() -> Option<String> {
    let from_env = std::env::var("SLIPMAT_DISCORD_CLIENT_ID").ok();
    let from_file = || {
        let path = slipmat_core::paths::config_dir()?.join("discord-client-id");
        std::fs::read_to_string(path).ok()
    };
    choose(from_env.or_else(from_file))
}

/// A configured value wins; `off` turns presence off; anything that is not
/// an id is ignored rather than sent to Discord to be refused.
fn choose(configured: Option<String>) -> Option<String> {
    match configured.map(|c| c.trim().to_owned()) {
        Some(c) if c.eq_ignore_ascii_case(OFF) => None,
        Some(c) if !c.is_empty() && c.chars().all(|ch| ch.is_ascii_digit()) => Some(c),
        _ => Some(CLIENT_ID.to_owned()),
    }
}

/// Start keeping Discord in step with whatever is sent on the returned handle.
pub fn start(client_id: String) -> Handle {
    let (handle, wanted) = watch::channel(None);
    tokio::task::spawn_local(run(client_id, wanted));
    handle
}

async fn run(client_id: String, mut wanted: watch::Receiver<Option<Presence>>) {
    let mut connection: Option<UnixStream> = None;
    // What Discord is showing as far as we know: `None` after a reconnect,
    // so whatever is wanted is sent again.
    let mut shown: Option<Option<Presence>> = None;
    loop {
        let want = wanted.borrow_and_update().clone();
        let worth_sending = match &shown {
            None => true,
            Some(shown) => !same(shown, &want),
        };
        if worth_sending {
            if connection.is_none() && want.is_some() {
                connection = connect(&client_id).await;
            }
            if let Some(stream) = connection.as_mut() {
                match set_activity(stream, want.as_ref()).await {
                    Ok(()) => shown = Some(want.clone()),
                    Err(err) => {
                        tracing::debug!(%err, "discord went away");
                        connection = None;
                        shown = None;
                    }
                }
            }
        }
        let retry = connection.is_none() && want.is_some();
        tokio::select! {
            changed = wanted.changed() => if changed.is_err() { return },
            _ = tokio::time::sleep(RETRY), if retry => {}
        }
    }
}

/// Whether Discord would show the same thing for both: the same track, in
/// the same state, started at the same moment give or take a clock tick.
fn same(a: &Option<Presence>, b: &Option<Presence>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => {
            let time_agrees = a.paused || (a.start_ms - b.start_ms).abs() < SEEK_MS;
            a.track == b.track
                && a.title == b.title
                && a.cover == b.cover
                && a.paused == b.paused
                && a.quality == b.quality
                && a.place == b.place
                && time_agrees
        }
        _ => false,
    }
}

/// Discord's socket: the first of `discord-ipc-0..9` that answers, in the
/// runtime directory or where the Flatpak and Snap builds put it.
async fn connect(client_id: &str) -> Option<UnixStream> {
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")?);
    let dirs = [
        runtime.clone(),
        runtime.join("app/com.discordapp.Discord"),
        runtime.join("snap.discord"),
    ];
    for dir in &dirs {
        for n in 0..10 {
            let Ok(mut stream) = UnixStream::connect(dir.join(format!("discord-ipc-{n}"))).await
            else {
                continue;
            };
            match handshake(&mut stream, client_id).await {
                Ok(()) => {
                    tracing::info!("connected to discord");
                    return Some(stream);
                }
                // A wrong id is worth saying loudly: it will never work.
                Err(err) => tracing::warn!(%err, "discord refused the handshake"),
            }
        }
    }
    None
}

async fn handshake(stream: &mut UnixStream, client_id: &str) -> anyhow::Result<()> {
    write_frame(
        stream,
        HANDSHAKE,
        &json!({ "v": 1, "client_id": client_id }),
    )
    .await?;
    let (_, reply) = read_frame(stream).await?;
    match reply["evt"].as_str() {
        Some("READY") => Ok(()),
        _ => anyhow::bail!("{}", reply["message"].as_str().unwrap_or("no READY")),
    }
}

async fn set_activity(stream: &mut UnixStream, presence: Option<&Presence>) -> anyhow::Result<()> {
    let nonce = format!("{:x}", now_ms());
    let message = json!({
        "cmd": "SET_ACTIVITY",
        "args": { "pid": std::process::id(), "activity": presence.map(activity) },
        "nonce": nonce,
    });
    write_frame(stream, FRAME, &message).await?;
    let (_, reply) = read_frame(stream).await?;
    if reply["evt"].as_str() == Some("ERROR") {
        tracing::warn!(reply = %reply["data"], "discord rejected the activity");
    }
    Ok(())
}

/// The activity: "Listening to", the title and artist, the cover with the
/// album and quality under it, the place in the queue, and while
/// playing the start and end so Discord draws its own progress bar.
fn activity(p: &Presence) -> Value {
    let state = if p.paused {
        format!("已暫停 · {}", p.artist)
    } else {
        p.artist.clone()
    };
    let mut under_cover = vec![p.album.as_str()];
    under_cover.extend(p.quality.as_deref());
    let mut activity = json!({
        // 2 is "Listening to".
        "type": 2,
        // Name the song in the member list rather than the application.
        "status_display_type": 2,
        "details": field(&p.title),
        "state": field(&state),
        "assets": { "large_text": field(&under_cover.join(" · ")) },
    });
    if !p.paused {
        activity["timestamps"] = json!({ "start": p.start_ms, "end": p.end_ms });
    }
    if let Some(cover) = &p.cover {
        activity["assets"]["large_image"] = json!(cover);
    }
    if let Some(link) = &p.link {
        activity["details_url"] = json!(link);
        activity["buttons"] = json!([{ "label": "在 Apple Music 上聆聽", "url": link }]);
    }
    if let Some((at, of)) = p.place.filter(|&(_, of)| of > 1) {
        // Drawn as "(3 of 12)" beside the state; the id only has to be stable.
        activity["party"] = json!({ "id": "slipmat-queue", "size": [at, of] });
    }
    activity
}

/// Discord rejects a text under two characters or over 128.
fn field(text: &str) -> String {
    let mut text: String = text.chars().take(128).collect();
    while text.chars().count() < 2 {
        text.push(' ');
    }
    text
}

async fn write_frame(stream: &mut UnixStream, op: u32, body: &Value) -> anyhow::Result<()> {
    let body = serde_json::to_vec(body)?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    stream.write_all(&frame).await?;
    Ok(())
}

async fn read_frame(stream: &mut UnixStream) -> anyhow::Result<(u32, Value)> {
    let read = async {
        let mut head = [0u8; 8];
        stream.read_exact(&mut head).await?;
        let op = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as usize;
        anyhow::ensure!(len <= 1 << 20, "a reply of {len} bytes is not a reply");
        let mut body = vec![0u8; len];
        stream.read_exact(&mut body).await?;
        Ok((op, serde_json::from_slice(&body)?))
    };
    tokio::time::timeout(REPLY, read).await?
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn presence(start_ms: i64) -> Presence {
        Presence {
            track: "1".into(),
            title: "KICK BACK".into(),
            artist: "米津玄師".into(),
            album: "KICK BACK - Single".into(),
            cover: Some("https://example.invalid/cover.jpg".into()),
            link: Some("https://music.apple.com/song/1".into()),
            start_ms,
            end_ms: start_ms + 193_000,
            paused: false,
            quality: Some("ALAC · 936 kbps".into()),
            place: Some((3, 12)),
        }
    }

    #[test]
    fn a_clock_tick_is_not_worth_an_update_and_a_seek_is() {
        // Discord allows five updates in twenty seconds; the daemon publishes
        // twice a second. Only a change a person would notice goes out.
        assert!(same(&Some(presence(1_000)), &Some(presence(1_900))));
        assert!(!same(&Some(presence(1_000)), &Some(presence(30_000))));
        assert!(!same(&Some(presence(1_000)), &None));
    }

    #[test]
    fn the_activity_says_listening_with_a_progress_bar() {
        let a = activity(&presence(1_000));
        assert_eq!(a["type"], 2);
        assert_eq!(a["details"], "KICK BACK");
        assert_eq!(a["state"], "米津玄師");
        assert_eq!(a["timestamps"]["end"], 194_000);
        assert_eq!(a["buttons"][0]["url"], "https://music.apple.com/song/1");
        assert_eq!(
            a["assets"]["large_text"],
            "KICK BACK - Single · ALAC · 936 kbps"
        );
        assert_eq!(a["party"]["size"], json!([3, 12]));
    }

    #[test]
    fn a_pause_is_shown_without_a_clock_and_a_paused_clock_never_updates() {
        let paused = |start_ms| Presence {
            paused: true,
            ..presence(start_ms)
        };
        let a = activity(&paused(1_000));
        assert_eq!(a["state"], "已暫停 · 米津玄師");
        assert!(a.get("timestamps").is_none());
        // While paused, "when it started" moves with the wall clock.
        assert!(same(&Some(paused(1_000)), &Some(paused(60_000))));
        assert!(!same(&Some(paused(1_000)), &Some(presence(1_000))));
    }

    #[test]
    fn a_change_of_quality_or_place_is_worth_an_update() {
        let base = presence(1_000);
        let aac = Presence {
            quality: Some("AAC · 256 kbps".into()),
            ..presence(1_000)
        };
        let later = Presence {
            place: Some((4, 12)),
            ..presence(1_000)
        };
        for other in [aac, later] {
            assert!(!same(&Some(base.clone()), &Some(other)));
        }
    }

    #[test]
    fn the_built_in_id_is_used_unless_replaced_or_turned_off() {
        assert_eq!(choose(None).as_deref(), Some(CLIENT_ID));
        assert_eq!(choose(Some("123\n".into())).as_deref(), Some("123"));
        assert_eq!(choose(Some(" OFF ".into())), None);
        assert_eq!(choose(Some("not an id".into())).as_deref(), Some(CLIENT_ID));
    }

    #[test]
    fn short_and_long_texts_are_fitted_to_what_discord_accepts() {
        assert_eq!(field("A"), "A ");
        assert_eq!(field(&"x".repeat(300)).chars().count(), 128);
    }

    #[tokio::test]
    async fn frames_are_opcode_length_then_json() {
        let (mut a, mut b) = UnixStream::pair().expect("pair");
        write_frame(&mut a, FRAME, &json!({ "evt": "READY" }))
            .await
            .expect("write");
        let (op, body) = read_frame(&mut b).await.expect("read");
        assert_eq!(op, FRAME);
        assert_eq!(body["evt"], "READY");
    }
}
