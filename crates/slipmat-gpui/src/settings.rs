// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! What a person chose for this window, kept between runs in
//! `~/.config/slipmat/gpui.json`. Preferences only: never a token (rule 7).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::theme::Background;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub background: Background,
    /// The picture for `Background::Image`.
    #[serde(default)]
    pub image: Option<PathBuf>,
    /// Whether the accent follows the cover that is playing, or stays red.
    #[serde(default = "yes")]
    pub cover_accent: bool,
}

fn yes() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            background: Background::default(),
            image: None,
            cover_accent: true,
        }
    }
}

fn file() -> Option<PathBuf> {
    Some(slipmat_core::paths::config_dir()?.join("gpui.json"))
}

impl Settings {
    /// What was saved, or the defaults: a missing or unreadable file is a
    /// first run, not an error.
    pub fn load() -> Self {
        file()
            .and_then(|f| std::fs::read(f).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Best effort: a choice that cannot be saved still holds for this run.
    pub fn save(&self) {
        let Some(path) = file() else { return };
        let Ok(bytes) = serde_json::to_vec_pretty(self) else {
            return;
        };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = slipmat_core::artwork::write_atomically(&path, &bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_read_back_what_was_written_and_default_when_absent() {
        let chosen = Settings {
            background: Background::Image,
            image: Some("/pictures/sleeve.jpg".into()),
            cover_accent: false,
        };
        let text = serde_json::to_string(&chosen).expect("writes");
        assert!(text.contains(r#""image""#));
        let back: Settings = serde_json::from_str(&text).expect("reads");
        assert_eq!(back, chosen);
        let empty: Settings = serde_json::from_str("{}").expect("reads");
        assert_eq!(empty.background, Background::Ink);
        assert!(empty.cover_accent, "follows the cover unless turned off");
    }
}
