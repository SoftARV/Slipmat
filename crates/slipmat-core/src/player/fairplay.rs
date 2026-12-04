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
use slipmat_drm::DrmBackend;
use slipmat_drm::audio::AudioSession;
use slipmat_drm::pipeline;
pub use slipmat_drm::pipeline::PipelineConfig;

use super::protocol::{Event, Item, PlaybackState, Queue};

type SharedSession = Arc<AudioSession>;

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
    let mut session: Option<SharedSession> = None;
    let mut position_tick: Option<tokio::task::JoinHandle<()>> = None;

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            FairPlayCommand::SetQueue {
                catalog_ids,
                start,
                start_playing,
            } => {
                stop_position_tick(&mut position_tick);
                if let Some(s) = session.take() {
                    s.stop().await;
                }

                queue = catalog_ids;
                position = start.min(queue.len().saturating_sub(1));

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
                    play_current(
                        &drm,
                        &config,
                        &queue,
                        position,
                        &evt_tx,
                        &mut session,
                        &mut position_tick,
                    )
                    .await;
                }
            }

            FairPlayCommand::Play => {
                if let Some(ref s) = session {
                    s.resume().await;
                    let _ = evt_tx.send(Event::PlaybackState {
                        state: PlaybackState::Playing,
                    });
                } else if !queue.is_empty() {
                    play_current(
                        &drm,
                        &config,
                        &queue,
                        position,
                        &evt_tx,
                        &mut session,
                        &mut position_tick,
                    )
                    .await;
                }
            }

            FairPlayCommand::Pause => {
                if let Some(ref s) = session {
                    s.pause().await;
                }
                stop_position_tick(&mut position_tick);
                let _ = evt_tx.send(Event::PlaybackState {
                    state: PlaybackState::Paused,
                });
            }

            FairPlayCommand::Stop => {
                stop_position_tick(&mut position_tick);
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
                    stop_position_tick(&mut position_tick);
                    if let Some(s) = session.take() {
                        s.stop().await;
                    }
                    play_current(
                        &drm,
                        &config,
                        &queue,
                        position,
                        &evt_tx,
                        &mut session,
                        &mut position_tick,
                    )
                    .await;
                }
            }

            FairPlayCommand::Previous => {
                if position > 0 {
                    position -= 1;
                    stop_position_tick(&mut position_tick);
                    if let Some(s) = session.take() {
                        s.stop().await;
                    }
                    play_current(
                        &drm,
                        &config,
                        &queue,
                        position,
                        &evt_tx,
                        &mut session,
                        &mut position_tick,
                    )
                    .await;
                }
            }

            FairPlayCommand::Seek { .. } => {
                tracing::warn!("seek not supported in FairPlay subprocess mode");
            }

            FairPlayCommand::Enqueue { catalog_ids, next } => {
                let insert_at = if next { position + 1 } else { queue.len() };
                let insert_at = insert_at.min(queue.len());
                for (i, id) in catalog_ids.into_iter().enumerate() {
                    queue.insert(insert_at + i, id);
                }
                emit_queue(&queue, position, &evt_tx);
            }

            FairPlayCommand::RemoveFromQueue { index } => {
                if index < queue.len() && index != position {
                    queue.remove(index);
                    if index < position {
                        position -= 1;
                    }
                    emit_queue(&queue, position, &evt_tx);
                }
            }

            FairPlayCommand::MoveInQueue { from, to } => {
                if from < queue.len() && to < queue.len() && from != to {
                    let id = queue.remove(from);
                    let to = if to > from { to - 1 } else { to };
                    queue.insert(to, id);
                    // Track the current position through the move.
                    if from == position {
                        position = to;
                    } else if from < position && to >= position {
                        position -= 1;
                    } else if from > position && to <= position {
                        position += 1;
                    }
                    emit_queue(&queue, position, &evt_tx);
                }
            }
        }
    }
}

fn emit_queue(
    queue: &[String],
    position: usize,
    evt_tx: &mpsc::UnboundedSender<Event>,
) {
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
}

fn stop_position_tick(handle: &mut Option<tokio::task::JoinHandle<()>>) {
    if let Some(h) = handle.take() {
        h.abort();
    }
}

/// Decrypt and play the track at `position` in the queue.
async fn play_current(
    drm: &DrmBackend,
    config: &PipelineConfig,
    queue: &[String],
    position: usize,
    evt_tx: &mpsc::UnboundedSender<Event>,
    session: &mut Option<SharedSession>,
    position_tick: &mut Option<tokio::task::JoinHandle<()>>,
) {
    let adam_id = &queue[position];

    let _ = evt_tx.send(Event::PlaybackState {
        state: PlaybackState::Loading,
    });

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

    let mut buf = Vec::new();
    if let Err(e) = pipeline::decrypt_track(drm, config, adam_id, &media, &mut buf).await {
        tracing::error!(?e, adam_id, "decryption failed");
        let _ = evt_tx.send(Event::Error {
            code: "decrypt-failed".into(),
            detail: format!("{e:#}"),
        });
        return;
    }

    let duration_ms = media.duration_ms;
    let item = Item {
        catalog_id: Some(adam_id.clone()),
        duration_ms,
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

    match AudioSession::play(buf, duration_ms).await {
        Ok(s) => {
            let _ = evt_tx.send(Event::PlaybackState {
                state: PlaybackState::Playing,
            });

            let sess: SharedSession = Arc::new(s);

            // 1 Hz position tick — reports position and detects track end.
            let tx = evt_tx.clone();
            let sess_tick = sess.clone();
            *position_tick = Some(tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    if sess_tick.is_finished() {
                        let _ = tx.send(Event::PlaybackState {
                            state: PlaybackState::Completed,
                        });
                        break;
                    }
                    if sess_tick.is_playing() {
                        let _ = tx.send(Event::Position {
                            position_ms: sess_tick.position_ms(),
                            duration_ms,
                        });
                    }
                }
            }));

            *session = Some(sess);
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
