// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio output for decrypted FairPlay streams.
//!
//! Takes decrypted fMP4 (ALAC or AAC) data and plays it through the system
//! audio stack. The implementation uses a subprocess pipeline rather than
//! linking GStreamer or libvlc directly, keeping the dependency light:
//!
//!   decrypted fMP4 → stdin of `ffplay -nodisp -autoexit -` (or `gst-play`)
//!
//! For production use, this should be replaced with a proper GStreamer
//! pipeline or libvlc integration (like Kapple_Music's engine/core/vlc/).
//! The subprocess approach lets us verify the full chain without committing
//! to a multimedia framework yet.
//!
//! The AudioPlayer is designed to be driven by the same command protocol
//! the sidecar uses: play, pause, seek, stop. Position reporting is done
//! via a callback.

use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Mutex;

/// A handle to an audio playback session.
///
/// Each session plays one track. For gapless playback, the next session
/// should be prepared before the current one ends — this is the same
/// principle as MusicKit's queue (rule 3), applied at the audio layer.
pub struct AudioSession {
    child: Arc<Mutex<Option<tokio::process::Child>>>,
    playing: Arc<AtomicBool>,
}

impl AudioSession {
    /// Start playing decrypted audio data.
    ///
    /// `data` is the complete decrypted fMP4 (ALAC or AAC). The audio is
    /// fed to ffplay's stdin in a background task.
    pub async fn play(data: Vec<u8>) -> Result<Self> {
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

        // Feed the audio data in a background task.
        let p = playing.clone();
        tokio::spawn(async move {
            if let Err(e) = stdin.write_all(&data).await {
                tracing::warn!(?e, "writing to audio player");
            }
            // Closing stdin signals EOF — the player finishes the track.
            drop(stdin);
            p.store(false, Ordering::Relaxed);
        });

        let child = Arc::new(Mutex::new(Some(child)));

        Ok(Self { child, playing })
    }

    /// Whether audio is still being written to the player.
    pub fn is_playing(&self) -> bool {
        self.playing.load(Ordering::Relaxed)
    }

    /// Wait for the player to finish.
    pub async fn wait(&self) -> Result<()> {
        if let Some(child) = self.child.lock().await.as_mut() {
            let status = child.wait().await.context("waiting for audio player")?;
            if !status.success() {
                tracing::warn!(?status, "audio player exited with error");
            }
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
}

struct PlayerInfo {
    binary: String,
    args: Vec<String>,
}

/// Find an available audio player on the system.
///
/// Preference order:
/// 1. ffplay (from ffmpeg) — lightweight, ubiquitous
/// 2. gst-play-1.0 (from GStreamer) — common on GNOME
/// 3. mpv — heavier but very capable
fn find_player() -> Result<PlayerInfo> {
    // ffplay: the lightest option. -nodisp suppresses the video window,
    // -autoexit exits when the stream ends, - reads from stdin.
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

    // gst-play-1.0: GStreamer's built-in player.
    if which("gst-play-1.0") {
        return Ok(PlayerInfo {
            binary: "gst-play-1.0".into(),
            args: vec!["fd://0".into()],
        });
    }

    // mpv: widely available.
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
        "no audio player found. Install ffplay (ffmpeg), gst-play-1.0 (gstreamer), or mpv."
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
