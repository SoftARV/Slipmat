// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Playback: the sidecar contract, the child's lifetime, and our mirror of its
//! state. Nothing here draws anything.

pub mod fairplay;
pub mod protocol;
pub mod sidecar;
pub mod state;

pub use sidecar::Incoming;
pub use state::PlayerState;

/// Which playback backend to use.
///
/// The sidecar (Widevine via Chromium) is the default and handles
/// authentication, token harvesting and DRM playback in one process.
///
/// FairPlay uses Apple's Android libraries through libhybris for
/// decryption, and an external audio player for output. The sidecar
/// is still needed for token harvesting — it just does not play audio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum PlaybackBackend {
    /// Widevine sidecar: audio plays inside the hidden Chromium.
    #[default]
    Sidecar,
    /// FairPlay via libhybris: audio plays through a native pipeline.
    FairPlay,
}

impl PlaybackBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sidecar => "sidecar",
            Self::FairPlay => "fairplay",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "fairplay" => Self::FairPlay,
            _ => Self::Sidecar,
        }
    }
}
