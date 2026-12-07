// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! FairPlay playback backend — an alternative to the Widevine sidecar.
//!
//! When the DRM libraries are present and authenticated, this module can
//! play tracks by fetching their HLS manifest, decrypting the CBCS audio,
//! and piping it to a system audio player. It produces the same `Event`
//! variants that the sidecar does, so the rest of the app — `PlayerState`,
//! MPRIS, the UI — does not need to know which backend is active.
//!
//! The integration point is `FairPlayPlayer`, which the app creates when
//! FairPlay is available and delegates playback commands to.

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use tokio::sync::mpsc;

pub use slipmat_drm::AuthPromptFn;
pub use slipmat_drm::DrmBackend;
use slipmat_drm::audio::AudioSession;
pub use slipmat_drm::hls::Quality;
use slipmat_drm::pipeline;

use super::protocol::{Event, Item, PlaybackState, Queue, RepeatMode};

/// One track on its way out of the speakers: the output, and the download
/// still feeding it. Stopping one without the other leaks a download into
/// nothing, or leaves a download with no output.
struct Playing {
    audio: Arc<AudioSession>,
    feed: tokio::task::JoinHandle<()>,
    tick: tokio::task::JoinHandle<()>,
}

impl Playing {
    async fn stop(self) {
        self.tick.abort();
        self.feed.abort();
        self.audio.stop().await;
    }
}

/// Commands the app sends to the FairPlay player.
#[derive(Debug)]
pub enum FairPlayCommand {
    /// Play a list of tracks starting at the given position.
    SetQueue {
        catalog_ids: Vec<String>,
        start: usize,
        start_playing: bool,
    },
    Play,
    Pause,
    Stop,
    Next,
    Previous,
    Seek {
        position_ms: u64,
    },
    /// Add tracks to the queue. `next` inserts right after the current track.
    Enqueue {
        catalog_ids: Vec<String>,
        next: bool,
    },
    /// Remove one track by its position in the queue.
    RemoveFromQueue {
        index: usize,
    },
    /// Move a track within the queue.
    MoveInQueue {
        from: usize,
        to: usize,
    },
    /// Which rendition to stream from the next track on.
    SetQuality(Quality),
    /// Shuffle what comes after the current track, or put the order back.
    SetShuffle(bool),
    SetRepeat(RepeatMode),
    /// Sent by the player to itself when a track runs out. `track` is which
    /// start it belongs to, so one that ends just as another is chosen is
    /// recognised as stale rather than skipping the new one.
    TrackEnded {
        track: u64,
    },
    /// Sent by the player to itself when a track's download ends, either way.
    Streamed {
        track: u64,
        result: Result<pipeline::Throughput, String>,
    },
}

/// How far before its stated length a track may end and still count as
/// having played out: Apple's durations and the decoder's disagree by a little.
const CUT_SHORT_MS: u64 = 5_000;

/// Lossless needs about 2 Mbps sustained; a download slower than this many
/// times its bitrate is one hiccup away from a stall.
const HEADROOM: f64 = 1.5;
/// ALAC 24-bit/48 kHz, Apple's usual lossless rendition.
const LOSSLESS_KBPS: f64 = 2_000.0;

/// The FairPlay playback backend.
///
/// Created once when the DRM libraries are available. The app sends
/// commands through the channel and receives events back — the same
/// events the sidecar would produce.
pub struct FairPlayPlayer {
    drm: Arc<DrmBackend>,
    cmd_tx: mpsc::UnboundedSender<FairPlayCommand>,
}

impl FairPlayPlayer {
    /// Initialise the FairPlay backend.
    ///
    /// `lib64_dir` is the path to the fetched Android libraries.
    /// Returns the player and a receiver of events (same shape as
    /// sidecar events).
    pub fn new(
        lib64_dir: PathBuf,
        quality: Quality,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let drm = DrmBackend::init(&lib64_dir).context("initialising FairPlay DRM")?;
        let drm = Arc::new(drm);

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel();

        let player = Player {
            drm: drm.clone(),
            evt_tx,
            cmd_tx: cmd_tx.clone(),
            quality,
            stepped_down: false,
            streaming: None,
            retried: false,
            renewed: false,
            resume_ms: None,
            ran_out: false,
            repeat: RepeatMode::None,
            unshuffled: None,
            queue: Vec::new(),
            position: 0,
            playing: None,
            track: 0,
        };
        tokio::spawn(player.run(cmd_rx));

        Ok((Self { drm, cmd_tx }, evt_rx))
    }

    /// Send a command to the player.
    pub fn send(&self, cmd: FairPlayCommand) {
        if self.cmd_tx.send(cmd).is_err() {
            tracing::warn!("FairPlay player command dropped: channel closed");
        }
    }

    /// Whether the DRM backend is ready for playback.
    pub fn is_ready(&self) -> bool {
        self.drm.is_ready()
    }

    /// A clonable handle to the DRM backend, for running blocking auth
    /// on a background thread.
    pub fn drm(&self) -> Arc<DrmBackend> {
        self.drm.clone()
    }

    /// Authenticate with Apple's FairPlay backend.
    ///
    /// `auth_cb` is called when Apple requests a 2FA verification code.
    /// It receives the prompt type (e.g. "2fa") and must return the code,
    /// or `None` to cancel authentication.
    pub fn authenticate(
        &self,
        device_info: &str,
        username: &str,
        password: &str,
        auth_cb: Option<slipmat_drm::AuthPromptFn>,
    ) -> Result<()> {
        self.drm
            .authenticate(device_info, username, password, auth_cb)
    }
}

/// The player's state, owned by its loop.
struct Player {
    drm: Arc<DrmBackend>,
    evt_tx: mpsc::UnboundedSender<Event>,
    /// Its own command channel, for `TrackEnded`.
    cmd_tx: mpsc::UnboundedSender<FairPlayCommand>,
    /// What was chosen.
    quality: Quality,
    /// Lossless stepped down to AAC because the network could not carry it.
    /// Cleared when a download shows it can, or when a quality is chosen.
    stepped_down: bool,
    /// What the current track is streaming as.
    streaming: Option<(Quality, pipeline::Rendition)>,
    /// The current track already failed once and was restarted in AAC.
    retried: bool,
    /// The current track was cut short once and restarted on a new lease.
    renewed: bool,
    /// Where the next track to start should pick up, once it is audible.
    resume_ms: Option<u64>,
    /// The queue played to its end: tracks added now should start playing.
    ran_out: bool,
    repeat: RepeatMode,
    /// The order before shuffling, to go back to; `Some` while shuffled.
    unshuffled: Option<Vec<String>>,
    queue: Vec<String>,
    position: usize,
    playing: Option<Playing>,
    /// Counts track starts; see `FairPlayCommand::TrackEnded`.
    track: u64,
}

impl Player {
    async fn run(mut self, mut cmd_rx: mpsc::UnboundedReceiver<FairPlayCommand>) {
        while let Some(cmd) = cmd_rx.recv().await {
            self.handle(cmd).await;
        }
    }

    async fn handle(&mut self, cmd: FairPlayCommand) {
        match cmd {
            FairPlayCommand::SetQueue {
                catalog_ids,
                start,
                start_playing,
            } => {
                self.halt().await;
                self.position = start.min(catalog_ids.len().saturating_sub(1));
                self.queue = catalog_ids;
                if self.unshuffled.is_some() {
                    // The clicked track first, everything else after it in any order.
                    self.unshuffled = Some(self.queue.clone());
                    let first = self.queue.remove(self.position);
                    shuffle(&mut self.queue);
                    self.queue.insert(0, first);
                    self.position = 0;
                }
                self.emit(Event::Queue(
                    self.queue_event(super::protocol::QueueChange::Items),
                ));
                if start_playing && !self.queue.is_empty() {
                    self.play_current().await;
                }
            }
            FairPlayCommand::Play => match &self.playing {
                Some(p) => {
                    p.audio.resume().await;
                    self.emit_state(PlaybackState::Playing);
                }
                None if !self.queue.is_empty() => self.play_current().await,
                None => {}
            },
            FairPlayCommand::Pause => {
                if let Some(p) = &self.playing {
                    p.audio.pause().await;
                }
                self.emit_state(PlaybackState::Paused);
            }
            FairPlayCommand::Stop => {
                self.halt().await;
                self.emit_state(PlaybackState::Stopped);
            }
            FairPlayCommand::Next => match self.repeat {
                RepeatMode::All if self.position + 1 == self.queue.len() => self.go_to(0).await,
                _ => self.step(1).await,
            },
            FairPlayCommand::Previous => self.step(-1).await,
            FairPlayCommand::TrackEnded { track } if track == self.track => {
                if self.cut_short().await {
                    return;
                }
                self.emit_state(PlaybackState::Completed);
                if self.repeat == RepeatMode::One {
                    self.go_to(self.position).await;
                } else if self.position + 1 < self.queue.len() {
                    self.step(1).await;
                } else if self.repeat == RepeatMode::All && !self.queue.is_empty() {
                    self.go_to(0).await;
                } else {
                    self.halt().await;
                    self.ran_out = true;
                    self.emit_state(PlaybackState::Ended);
                }
            }
            FairPlayCommand::TrackEnded { .. } => {}
            FairPlayCommand::Streamed { track, result } if track == self.track => {
                self.streamed(result).await;
            }
            FairPlayCommand::Streamed { .. } => {}
            FairPlayCommand::Seek { position_ms } => {
                let Some(p) = &self.playing else { return };
                if p.audio.seek(position_ms) {
                    self.emit(Event::Position {
                        position_ms,
                        duration_ms: p.audio.duration_ms(),
                    });
                } else {
                    tracing::warn!(position_ms, "the audio output refused the seek");
                }
            }
            FairPlayCommand::SetQuality(quality) => {
                tracing::info!(
                    ?quality,
                    "FairPlay quality chosen; applies from the next track"
                );
                self.quality = quality;
                self.stepped_down = false;
            }
            FairPlayCommand::SetRepeat(mode) => self.repeat = mode,
            FairPlayCommand::SetShuffle(true) if self.unshuffled.is_none() => {
                self.unshuffled = Some(self.queue.clone());
                if let Some(rest) = self.queue.get_mut(self.position + 1..) {
                    shuffle(rest);
                }
                self.emit_queue();
            }
            FairPlayCommand::SetShuffle(false) => {
                if let Some(order) = self.unshuffled.take() {
                    let current = self.queue.get(self.position);
                    self.position = current
                        .and_then(|id| order.iter().position(|o| o == id))
                        .unwrap_or(0);
                    self.queue = order;
                    self.emit_queue();
                }
            }
            FairPlayCommand::SetShuffle(true) => {}
            FairPlayCommand::Enqueue { catalog_ids, next } => {
                let at = if next {
                    self.position + 1
                } else {
                    self.queue.len()
                };
                let at = at.min(self.queue.len());
                if let Some(order) = &mut self.unshuffled {
                    let after = match self.queue.get(self.position) {
                        Some(current) if next => order
                            .iter()
                            .position(|o| o == current)
                            .map_or(order.len(), |i| i + 1),
                        _ => order.len(),
                    };
                    order.splice(after..after, catalog_ids.iter().cloned());
                }
                self.queue.splice(at..at, catalog_ids);
                self.emit_queue();
                if self.ran_out && self.playing.is_none() {
                    self.step(1).await;
                }
            }
            FairPlayCommand::RemoveFromQueue { index } => {
                if index < self.queue.len() && index != self.position {
                    let gone = self.queue.remove(index);
                    if let Some(order) = &mut self.unshuffled
                        && let Some(i) = order.iter().position(|o| *o == gone)
                    {
                        order.remove(i);
                    }
                    if index < self.position {
                        self.position -= 1;
                    }
                    self.emit_queue();
                }
            }
            FairPlayCommand::MoveInQueue { from, to } => {
                let len = self.queue.len();
                if from < len && to < len && from != to {
                    let id = self.queue.remove(from);
                    let to = if to > from { to - 1 } else { to };
                    self.queue.insert(to, id);
                    let p = self.position;
                    self.position = if from == p {
                        to
                    } else if from < p && to >= p {
                        p - 1
                    } else if from > p && to <= p {
                        p + 1
                    } else {
                        p
                    };
                    self.emit_queue();
                }
            }
        }
    }

    /// Move `by` tracks and play there, if there is a track there.
    async fn step(&mut self, by: isize) {
        let Some(next) = self
            .position
            .checked_add_signed(by)
            .filter(|&n| n < self.queue.len())
        else {
            return;
        };
        self.halt().await;
        self.position = next;
        self.play_current().await;
    }

    /// A download finished. Lossless that failed is tried once more in AAC;
    /// lossless that only just kept up steps the next tracks down; AAC that
    /// came down with room to spare for lossless steps them back up.
    async fn streamed(&mut self, result: Result<pipeline::Throughput, String>) {
        let Some((quality, rendition)) = self.streaming else {
            return;
        };
        match result {
            Err(detail) if quality == Quality::Lossless && !self.retried => {
                tracing::warn!(detail, "lossless download failed; retrying in AAC");
                self.stepped_down = true;
                self.halt().await;
                self.play_current().await;
                // After, because starting a track is what clears it.
                self.retried = true;
            }
            Err(detail) => self.emit(Event::Error {
                code: "decrypt-failed".into(),
                detail,
            }),
            Ok(took) => {
                let needed = f64::from(rendition.kbps) * HEADROOM;
                let kbps = took.kbps();
                if quality == Quality::Lossless && f64::from(kbps) < needed {
                    tracing::warn!(
                        kbps,
                        needed,
                        "network too slow for lossless; AAC from the next track"
                    );
                    self.stepped_down = true;
                } else if self.stepped_down && f64::from(kbps) >= LOSSLESS_KBPS * HEADROOM {
                    tracing::info!(kbps, "network has room for lossless again");
                    self.stepped_down = false;
                }
            }
        }
    }

    /// A track that ends well before its length decrypted only its prefetch
    /// part: Apple let the playback lease lapse without saying so. Renew it
    /// and pick up where the sound stopped — once, so a track that really is
    /// shorter than Apple says still moves on.
    async fn cut_short(&mut self) -> bool {
        let Some(p) = &self.playing else { return false };
        let (at, of) = (p.audio.position_ms(), p.audio.duration_ms());
        if self.renewed || of == 0 || at + CUT_SHORT_MS >= of {
            return false;
        }
        tracing::warn!(at, of, "track cut short; renewing the playback lease");
        let drm = self.drm.clone();
        match tokio::task::spawn_blocking(move || drm.renew_lease()).await {
            Ok(Ok(())) => tracing::info!("playback lease renewed"),
            Ok(Err(e)) => tracing::warn!(?e, "renewing the playback lease failed"),
            Err(e) => tracing::warn!(?e, "lease renewal task failed"),
        }
        self.halt().await;
        self.resume_ms = Some(at);
        self.play_current().await;
        // After, because starting a track is what clears it.
        self.renewed = true;
        true
    }

    /// What to ask for now: the choice, unless the network stepped it down.
    fn quality_now(&self) -> Quality {
        if self.stepped_down && self.quality == Quality::Lossless {
            Quality::High
        } else {
            self.quality
        }
    }

    async fn go_to(&mut self, position: usize) {
        self.halt().await;
        self.position = position;
        self.play_current().await;
    }

    async fn halt(&mut self) {
        if let Some(p) = self.playing.take() {
            p.stop().await;
        }
    }

    /// Start the track at `position`. Returns once audio is starting; the rest
    /// of the file streams in behind it.
    async fn play_current(&mut self) {
        let Some(adam_id) = self.queue.get(self.position).cloned() else {
            return;
        };
        self.retried = false;
        self.renewed = false;
        let resume_ms = self.resume_ms.take();
        self.track += 1;
        self.ran_out = false;
        let started = std::time::Instant::now();
        self.emit_state(PlaybackState::Loading);

        let quality = self.quality_now();
        let (media, rendition) = match pipeline::fetch_manifest(&self.drm, &adam_id, quality).await
        {
            Ok(found) => found,
            Err(e) => {
                self.fail("manifest-failed", &adam_id, e);
                // On to the next rather than stopping on a track Apple will not
                // give us; never past the end, so a queue of them cannot loop.
                if self.position + 1 < self.queue.len() {
                    let _ = self.cmd_tx.send(FairPlayCommand::Next);
                }
                return;
            }
        };
        self.streaming = Some((quality, rendition));
        self.emit(Event::Quality {
            kbps: Some(rendition.kbps),
            flavor: Some(rendition.codec.to_owned()),
        });

        let duration_ms = media.duration_ms;
        let (audio, feed) = match AudioSession::start(duration_ms).await {
            Ok(started) => started,
            Err(e) => return self.fail("playback-failed", &adam_id, e),
        };
        let audio = Arc::new(audio);

        let feed = tokio::spawn({
            let drm = self.drm.clone();
            let cmd_tx = self.cmd_tx.clone();
            let adam_id = adam_id.clone();
            let track = self.track;
            async move {
                // `feed` is dropped when this returns, which ends the stream.
                let result = pipeline::stream_track(&drm, &adam_id, &media, &feed).await;
                if let Err(e) = &result {
                    tracing::error!(?e, adam_id, "streaming failed");
                }
                let result = result.map_err(|e| format!("{e:#}"));
                let _ = cmd_tx.send(FairPlayCommand::Streamed { track, result });
            }
        });

        self.emit(Event::NowPlaying {
            item: Some(Item {
                catalog_id: Some(adam_id),
                duration_ms,
                ..Default::default()
            }),
            queue: self.queue_event(super::protocol::QueueChange::Position),
        });

        let tick = tokio::spawn(tick(
            audio.clone(),
            duration_ms,
            resume_ms,
            self.track,
            started,
            self.evt_tx.clone(),
            self.cmd_tx.clone(),
        ));
        self.playing = Some(Playing { audio, feed, tick });
    }

    fn fail(&self, code: &str, adam_id: &str, e: anyhow::Error) {
        tracing::error!(?e, adam_id, code, "FairPlay track failed");
        self.emit(Event::Error {
            code: code.into(),
            detail: format!("{e:#}"),
        });
    }

    fn queue_event(&self, reason: super::protocol::QueueChange) -> Queue {
        Queue {
            reason,
            position: self.position as i64,
            items: self
                .queue
                .iter()
                .map(|id| Item {
                    catalog_id: Some(id.clone()),
                    ..Default::default()
                })
                .collect(),
        }
    }

    fn emit_queue(&self) {
        self.emit(Event::Queue(
            self.queue_event(super::protocol::QueueChange::Items),
        ));
    }

    fn emit_state(&self, state: PlaybackState) {
        self.emit(Event::PlaybackState { state });
    }

    fn emit(&self, event: Event) {
        let _ = self.evt_tx.send(event);
    }
}

/// Where the track is, and whether it has run out.
///
/// `Playing` waits for the first sound: clients run their clock from it, and
/// said while the first fragment was still downloading, it ran seconds ahead
/// and then jumped back.
async fn tick(
    audio: Arc<AudioSession>,
    duration_ms: u64,
    resume_ms: Option<u64>,
    track: u64,
    started: std::time::Instant,
    evt_tx: mpsc::UnboundedSender<Event>,
    cmd_tx: mpsc::UnboundedSender<FairPlayCommand>,
) {
    let mut audible = false;
    loop {
        let period = if audible { 500 } else { 50 };
        tokio::time::sleep(std::time::Duration::from_millis(period)).await;
        if audio.is_finished() {
            let _ = cmd_tx.send(FairPlayCommand::TrackEnded { track });
            return;
        }
        if !audible && audio.is_playing() && audio.position_ms() > 0 {
            audible = true;
            tracing::info!(ms = started.elapsed().as_millis() as u64, "first sound");
            if let Some(at) = resume_ms
                && !audio.seek(at)
            {
                tracing::warn!(at, "could not pick up where the track was cut");
            }
            let _ = evt_tx.send(Event::PlaybackState {
                state: PlaybackState::Playing,
            });
        }
        if audible && audio.is_playing() {
            let _ = evt_tx.send(Event::Position {
                position_ms: audio.position_ms(),
                duration_ms,
            });
        }
    }
}

/// Fisher–Yates, seeded from the clock: a queue's order needs to look random
/// to a person, not to resist one.
fn shuffle<T>(items: &mut [T]) {
    let mut state = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64)
        | 1;
    for i in (1..items.len()).rev() {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        items.swap(i, (state % (i as u64 + 1)) as usize);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shuffling_keeps_every_track_once() {
        let mut ids: Vec<u32> = (0..200).collect();
        shuffle(&mut ids);
        assert_ne!(ids, (0..200).collect::<Vec<_>>());
        ids.sort_unstable();
        assert_eq!(ids, (0..200).collect::<Vec<_>>());
    }

    #[test]
    fn shuffling_nothing_or_one_is_fine() {
        shuffle::<u32>(&mut []);
        let mut one = [7];
        shuffle(&mut one);
        assert_eq!(one, [7]);
    }
}
