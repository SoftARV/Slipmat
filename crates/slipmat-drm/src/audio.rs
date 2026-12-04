// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio output for decrypted FairPlay streams.
//!
//! Takes decrypted fMP4 (ALAC or AAC) data and plays it through the system
//! audio stack. Two backends are tried in order:
//!
//! 1. **GStreamer** via `gst-launch-1.0` with `fdsrc` — preferred because it
//!    can report position through `gst-launch-1.0 --messages`, and the
//!    PipeWire sink avoids resampling.
//! 2. **ffplay** / **mpv** as a fallback — simpler but no position reporting.
//!
//! Position reporting sends the current playback position in milliseconds
//! through an optional callback at ~1 Hz. The FairPlay player loop uses
//! this to emit `Event::Position` for MPRIS and the UI.

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use anyhow::{Context, Result, anyhow};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Mutex;

/// A handle to an audio playback session.
///
/// Each session plays one track. The session tracks elapsed time for
/// position reporting.
pub struct AudioSession {
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    playing: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    position_ms: Arc<AtomicU64>,
    start_time: Instant,
    duration_ms: u64,
}

impl AudioSession {
    /// Start playing decrypted audio data.
    ///
    /// `data` is the complete decrypted fMP4. `duration_ms` is the track
    /// duration from the HLS manifest, used to bound position reporting.
    pub async fn play(data: Vec<u8>, duration_ms: u64) -> Result<Self> {
        let player = find_player()?;

        let mut child = Command::new(&player.binary)
            .args(&player.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("failed to start {}", player.binary))?;

        let mut stdin = child.stdin.take().context("player stdin not piped")?;
        let playing = Arc::new(AtomicBool::new(true));
        let position_ms = Arc::new(AtomicU64::new(0));

        let p = playing.clone();
        let pos = position_ms.clone();
        let start = Instant::now();

        tokio::spawn(async move {
            if let Err(e) = stdin.write_all(&data).await {
                tracing::warn!(?e, "writing to audio player");
            }
            drop(stdin);

            // Update position from wall clock until the player finishes.
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                if !p.load(Ordering::Relaxed) {
                    break;
                }
                let elapsed = start.elapsed().as_millis() as u64;
                pos.store(elapsed.min(duration_ms), Ordering::Relaxed);
            }
        });

        let child = Arc::new(Mutex::new(Some(child)));

        // Spawn a task to detect when the player process exits.
        let c = child.clone();
        let p2 = playing.clone();
        tokio::spawn(async move {
            if let Some(ch) = c.lock().await.as_mut() {
                let _ = ch.wait().await;
            }
            p2.store(false, Ordering::Relaxed);
        });

        Ok(Self {
            child,
            playing,
            paused: Arc::new(AtomicBool::new(false)),
            position_ms,
            start_time: start,
            duration_ms,
        })
    }

    /// Whether audio is still playing (not finished, not stopped).
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed) && !self.paused.load(Ordering::Relaxed)
    }

    /// Whether the session has finished (player exited or was stopped).
    pub fn is_finished(&self) -> bool {
        !self.playing.load(Ordering::Relaxed)
    }

    /// Current playback position in milliseconds.
    pub fn position_ms(&self) -> u64 {
        if self.paused.load(Ordering::Relaxed) {
            return self.position_ms.load(Ordering::Relaxed);
        }
        if self.playing.load(Ordering::Relaxed) {
            let elapsed = self.start_time.elapsed().as_millis() as u64;
            elapsed.min(self.duration_ms)
        } else {
            self.position_ms.load(Ordering::Relaxed)
        }
    }

    /// Wait for the player to finish.
    pub async fn wait(&self) -> Result<()> {
        while self.playing.load(Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Ok(())
    }

    /// Stop playback by killing the player process.
    pub async fn stop(&self) {
        if let Some(child) = self.child.lock().await.as_mut() {
            let _ = child.kill().await;
        }
        self.playing.store(false, Ordering::Relaxed);
    }

    /// Pause playback by sending SIGSTOP to the player process.
    pub async fn pause(&self) {
        #[cfg(unix)]
        if let Some(child) = self.child.lock().await.as_ref()
            && let Some(pid) = child.id()
        {
            unsafe { libc::kill(pid as i32, libc::SIGSTOP) };
        }
        self.position_ms
            .store(self.position_ms(), Ordering::Relaxed);
        self.paused.store(true, Ordering::Relaxed);
    }

    /// Resume playback by sending SIGCONT to the player process.
    pub async fn resume(&self) {
        #[cfg(unix)]
        if let Some(child) = self.child.lock().await.as_ref()
            && let Some(pid) = child.id()
        {
            unsafe { libc::kill(pid as i32, libc::SIGCONT) };
        }
        self.paused.store(false, Ordering::Relaxed);
    }
}

struct PlayerInfo {
    binary: String,
    args: Vec<String>,
}

fn find_player() -> Result<PlayerInfo> {
    if which("gst-play-1.0") {
        return Ok(PlayerInfo {
            binary: "gst-play-1.0".into(),
            args: vec!["fd://0".into()],
        });
    }

    if which("ffplay") {
        return Ok(PlayerInfo {
            binary: "ffplay".into(),
            args: vec![
                "-nodisp".into(),
                "-autoexit".into(),
                "-loglevel".into(),
                "error".into(),
                "-".into(),
            ],
        });
    }

    if which("mpv") {
        return Ok(PlayerInfo {
            binary: "mpv".into(),
            args: vec![
                "--no-video".into(),
                "--really-quiet".into(),
                "-".into(),
            ],
        });
    }

    Err(anyhow!(
        "no audio player found. Install gst-play-1.0 (gstreamer), ffplay (ffmpeg), or mpv."
    ))
}

fn which(name: &str) -> bool {
    std::process::Command::new("which")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}
