// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Audio output for decrypted FairPlay streams.
//!
//! When built with the `gst` feature (default), uses the GStreamer crate
//! directly — proper position queries, pause/resume, and a path to gapless
//! via `about-to-finish`. Falls back to a subprocess player when GStreamer
//! is not available at compile time.

#[cfg(feature = "gst")]
mod gst_backend;
#[cfg(feature = "gst")]
pub use gst_backend::AudioSession;

#[cfg(not(feature = "gst"))]
mod subprocess;
#[cfg(not(feature = "gst"))]
pub use subprocess::AudioSession;

/// The decrypted file, handed to the audio output a fragment at a time.
/// Dropping it ends the stream, which is how the output learns the file is
/// complete.
pub struct Feed(tokio::sync::mpsc::UnboundedSender<Piece>);

/// What travels down a [`Feed`].
enum Piece {
    /// The whole file's length, once the download knows it. Decrypting
    /// changes no size, so it is the encrypted file's `Content-Length`.
    /// Only random access needs it.
    #[cfg_attr(not(feature = "gst"), allow(dead_code))]
    Size(u64),
    Bytes(Vec<u8>),
}

impl Feed {
    pub fn push(&self, bytes: Vec<u8>) -> anyhow::Result<()> {
        self.send(Piece::Bytes(bytes))
    }

    pub fn set_size(&self, size: u64) -> anyhow::Result<()> {
        self.send(Piece::Size(size))
    }

    fn send(&self, piece: Piece) -> anyhow::Result<()> {
        self.0
            .send(piece)
            .map_err(|_| anyhow::anyhow!("the audio output has stopped"))
    }
}

fn feed() -> (Feed, tokio::sync::mpsc::UnboundedReceiver<Piece>) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    (Feed(tx), rx)
}
