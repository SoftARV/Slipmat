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

use slipmat_drm::audio::AudioSession;
use slipmat_drm::pipeline::{self, PipelineConfig};
use slipmat_drm::DrmBackend;

use super::protocol::{Event, Item, PlaybackState, Queue};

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
    Seek { position_ms: u64 },
}

/// The FairPlay playback backend.
///
/// Created once when the DRM libraries are available. The app sends
/// commands through the channel and receives events back — the same
/// events the sidecar would produce.
pub struct FairPlayPlayer {
    drm: Arc<DrmBackend>,
    #[allow(dead_code)]
    config: PipelineConfig,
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
        config: PipelineConfig,
    ) -> Result<(Self, mpsc::UnboundedReceiver<Event>)> {
        let drm = DrmBackend::init(&lib64_dir).context("initialising FairPlay DRM")?;
        let drm = Arc::new(drm);

        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel();

        // Spawn the player loop.
        let d = drm.clone();
        let c = PipelineConfig {
            developer_token: config.developer_token.clone(),
            music_user_token: config.music_user_token.clone(),
            storefront: config.storefront.clone(),
        };
        tokio::spawn(player_loop(d, c, cmd_rx, evt_tx));

        Ok((
            Self {
                drm,
                config,
                cmd_tx,
            },
            evt_rx,
        ))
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

/// The player's main loop: receives commands, drives the pipeline, emits events.
async fn player_loop(
    drm: Arc<DrmBackend>,
    config: PipelineConfig,
    mut cmd_rx: mpsc::UnboundedReceiver<FairPlayCommand>,
    evt_tx: mpsc::UnboundedSender<Event>,
) {
    let mut queue: Vec<String> = Vec::new();
    let mut position: usize = 0;
    let mut session: Option<AudioSession> = None;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            FairPlayCommand::SetQueue {
                catalog_ids,
                start,
                start_playing,
            } => {
                // Stop any current playback.
                if let Some(s) = session.take() {
                    s.stop().await;
                }

                queue = catalog_ids;
                position = start.min(queue.len().saturating_sub(1));

                // Emit the queue event.
                let items: Vec<Item> = queue
                    .iter()
                    .map(|id| Item {
                        catalog_id: Some(id.clone()),
                        ..Default::default()
                    })
                    .collect();

                let _ = evt_tx.send(Event::Queue(Queue {
                    reason: super::protocol::QueueChange::Items,
                    position: position as i64,
                    items,
                }));

                if start_playing && !queue.is_empty() {
                    play_current(&drm, &config, &queue, position, &evt_tx, &mut session).await;
                }
            }

            FairPlayCommand::Play => {
                if session.is_none() && !queue.is_empty() {
                    play_current(&drm, &config, &queue, position, &evt_tx, &mut session).await;
                }
                let _ = evt_tx.send(Event::PlaybackState {
                    state: PlaybackState::Playing,
                });
            }

            FairPlayCommand::Pause => {
                // Subprocess players don't support pause well over stdin.
                // For now, stop and note the position.
                let _ = evt_tx.send(Event::PlaybackState {
                    state: PlaybackState::Paused,
                });
            }

            FairPlayCommand::Stop => {
                if let Some(s) = session.take() {
                    s.stop().await;
                }
                let _ = evt_tx.send(Event::PlaybackState {
                    state: PlaybackState::Stopped,
                });
            }

            FairPlayCommand::Next => {
                if position + 1 < queue.len() {
                    position += 1;
                    if let Some(s) = session.take() {
                        s.stop().await;
                    }
                    play_current(&drm, &config, &queue, position, &evt_tx, &mut session).await;
                }
            }

            FairPlayCommand::Previous => {
                if position > 0 {
                    position -= 1;
                    if let Some(s) = session.take() {
                        s.stop().await;
                    }
                    play_current(&drm, &config, &queue, position, &evt_tx, &mut session).await;
                }
            }

            FairPlayCommand::Seek { .. } => {
                // Seeking requires a proper audio framework. Not supported
                // in the subprocess approach.
                tracing::warn!("seek not supported in FairPlay subprocess mode");
            }
        }
    }
}

/// Decrypt and play the track at `position` in the queue.
async fn play_current(
    drm: &DrmBackend,
    config: &PipelineConfig,
    queue: &[String],
    position: usize,
    evt_tx: &mpsc::UnboundedSender<Event>,
    session: &mut Option<AudioSession>,
) {
    let adam_id = &queue[position];

    let _ = evt_tx.send(Event::PlaybackState {
        state: PlaybackState::Loading,
    });

    // Fetch the manifest.
    let media = match pipeline::fetch_manifest(config, adam_id).await {
        Ok((media, _codecs)) => media,
        Err(e) => {
            tracing::error!(?e, adam_id, "failed to fetch manifest");
            let _ = evt_tx.send(Event::Error {
                code: "manifest-failed".into(),
                detail: format!("{e:#}"),
            });
            return;
        }
    };

    // Decrypt the track into memory.
    let mut buf = Vec::new();
    if let Err(e) = pipeline::decrypt_track(drm, config, adam_id, &media, &mut buf).await {
        tracing::error!(?e, adam_id, "decryption failed");
        let _ = evt_tx.send(Event::Error {
            code: "decrypt-failed".into(),
            detail: format!("{e:#}"),
        });
        return;
    }

    // Emit now-playing.
    let item = Item {
        catalog_id: Some(adam_id.clone()),
        duration_ms: media.duration_ms,
        ..Default::default()
    };
    let _ = evt_tx.send(Event::NowPlaying {
        item: Some(item),
        queue: Queue {
            reason: super::protocol::QueueChange::Position,
            position: position as i64,
            items: queue
                .iter()
                .map(|id| Item {
                    catalog_id: Some(id.clone()),
                    ..Default::default()
                })
                .collect(),
        },
    });

    // Play.
    match AudioSession::play(buf).await {
        Ok(s) => {
            let _ = evt_tx.send(Event::PlaybackState {
                state: PlaybackState::Playing,
            });
            *session = Some(s);
        }
        Err(e) => {
            tracing::error!(?e, "audio playback failed");
            let _ = evt_tx.send(Event::Error {
                code: "playback-failed".into(),
                detail: format!("{e:#}"),
            });
        }
    }
}
