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

fn file() -> Option<PathBuf> {
    Some(slipmat_core::paths::config_dir()?.join("slipmatd.ini"))
}

/// Whether autoplay was left on. Off when nothing was ever chosen, as the
/// web player starts.
pub fn autoplay() -> bool {
    file()
        .and_then(|f| std::fs::read_to_string(f).ok())
        .is_some_and(|text| read(&text, "autoplay") == Some("on"))
}

pub fn set_autoplay(on: bool) {
    let Some(file) = file() else {
        return;
    };
    let text = format!("autoplay={}\n", if on { "on" } else { "off" });
    if let Err(err) = slipmat_core::artwork::write_atomically(&file, text.as_bytes()) {
        tracing::warn!(%err, "could not keep the autoplay choice");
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
