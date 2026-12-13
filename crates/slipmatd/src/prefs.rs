// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a person chose for the player itself, rather than for one window:
//! `~/.config/slipmat/slipmatd.ini`, one `key=value` a line. Preferences only,
//! never a token (rule 7).
//!
//! **Kept here, not left to the web player.** music.apple.com remembers
//! autoplay in its own localStorage, but only restores it when it was on, and
//! under a key that is not ours to rely on. The daemon says what it should be
//! each time the player starts, so the choice is the same after any restart.

use std::path::PathBuf;

use slipmat_core::player::PlaybackBackend;
use slipmat_core::player::fairplay::Quality;

fn file() -> Option<PathBuf> {
    Some(slipmat_core::paths::config_dir()?.join("slipmatd.ini"))
}

fn read_file() -> Option<String> {
    file().and_then(|f| std::fs::read_to_string(f).ok())
}

/// Whether autoplay was left on. Off when nothing was ever chosen, as the
/// web player starts.
pub fn autoplay() -> bool {
    read_file().is_some_and(|text| read(&text, "autoplay") == Some("on"))
}

/// Which playback backend to use. Defaults to `Sidecar`.
pub fn playback_backend() -> PlaybackBackend {
    read_file()
        .and_then(|text| read(&text, "playback-backend").map(PlaybackBackend::parse))
        .unwrap_or_default()
}

/// The FairPlay rendition last chosen. Lossless when nothing was.
pub fn quality() -> Quality {
    read_file()
        .and_then(|text| read(&text, "quality").and_then(Quality::parse))
        .unwrap_or_default()
}

/// Whether to serve the LAN remote (`slipmat-remote`). Off unless chosen:
/// it opens a port on the network.
pub fn remote() -> bool {
    read_file().is_some_and(|text| read(&text, "remote") == Some("on"))
}

pub fn set_quality(quality: Quality) {
    update("quality", quality.as_str());
}

pub fn set_autoplay(on: bool) {
    update("autoplay", if on { "on" } else { "off" });
}

#[allow(dead_code)]
pub fn set_playback_backend(backend: PlaybackBackend) {
    update("playback-backend", backend.as_str());
}

fn update(key: &str, value: &str) {
    let Some(path) = file() else {
        return;
    };
    let mut lines: Vec<String> = read_file()
        .map(|t| t.lines().map(String::from).collect())
        .unwrap_or_default();

    let entry = format!("{key}={value}");
    if let Some(pos) = lines
        .iter()
        .position(|l| l.split_once('=').is_some_and(|(k, _)| k.trim() == key))
    {
        lines[pos] = entry;
    } else {
        lines.push(entry);
    }
    lines.push(String::new());

    let text = lines.join("\n");
    if let Err(err) = slipmat_core::artwork::write_atomically(&path, text.as_bytes()) {
        tracing::warn!(%err, key, "could not save preference");
    }
}

fn read<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|line| {
        let (k, v) = line.split_once('=')?;
        (k.trim() == key).then(|| v.trim())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_read_by_its_key_whatever_the_spacing() {
        assert_eq!(read("autoplay = on\n", "autoplay"), Some("on"));
        assert_eq!(read("other=1\nautoplay=off", "autoplay"), Some("off"));
        assert_eq!(read("", "autoplay"), None);
    }
}
