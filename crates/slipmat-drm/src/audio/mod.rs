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
