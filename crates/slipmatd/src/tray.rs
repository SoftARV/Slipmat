// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The tray icon: the way back to a window that was closed, and the one
//! place to stop the player for good.
//!
//! **The daemon's, not a window's.** The icon has to outlive the window — it
//! is how a closed one is brought back — and the daemon is what outlives it.
//! Clicking it shows the window: raised if one is open, started if not.
//!
//! ksni calls the tray from its own task, and a tray must be `Send`, while
//! the daemon is a single-threaded `Rc`. So the tray only *says* what was
//! chosen, down a channel, and the daemon does it on its own thread.

use ksni::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    Show,
    PlayPause,
    Next,
    Previous,
    Quit,
}

/// What the tray says about the music: its menu and its tooltip.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Playing {
    pub title: String,
    pub artist: String,
    pub playing: bool,
}

pub struct Tray {
    now: Playing,
    actions: UnboundedSender<Action>,
    /// The icon a person chose, or `None` for the shipped one by name.
    custom: Option<ksni::Icon>,
}

pub type Handle = ksni::Handle<Tray>;

/// Put the icon in the tray. `None` when there is no tray to put it in —
/// no StatusNotifierWatcher on the bus — which is a desktop without one,
/// not an error.
pub async fn start() -> Option<(Handle, UnboundedReceiver<Action>)> {
    let (actions, chosen) = unbounded_channel();
    let tray = Tray {
        now: Playing::default(),
        actions,
        custom: chosen_icon(),
    };
    match tray.spawn().await {
        Ok(handle) => Some((handle, chosen)),
        Err(err) => {
            tracing::info!(%err, "no tray to show an icon in");
            None
        }
    }
}

/// The chosen icon's pixels. Sent as a pixmap because a host looks a name up
/// in themes, and a chosen picture is a file in none of them.
fn chosen_icon() -> Option<ksni::Icon> {
    let (side, data) = slipmat_core::app_icon::argb(64)?;
    let side = side as i32;
    Some(ksni::Icon {
        width: side,
        height: side,
        data,
    })
}

impl Tray {
    pub fn reload_icon(&mut self) {
        self.custom = chosen_icon();
    }

    pub fn show(&mut self, now: Playing) {
        self.now = now;
    }

    fn item(&self, label: impl Into<String>, action: Action) -> MenuItem<Self> {
        StandardItem {
            label: label.into(),
            activate: Box::new(move |this: &mut Self| {
                let _ = this.actions.send(action);
            }),
            ..Default::default()
        }
        .into()
    }

    fn summary(&self) -> String {
        match (self.now.title.is_empty(), self.now.artist.is_empty()) {
            (true, _) => "沒有播放中的歌曲".into(),
            (false, true) => self.now.title.clone(),
            (false, false) => format!("{} — {}", self.now.title, self.now.artist),
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "slipmat".into()
    }

    fn title(&self) -> String {
        "Slipmat".into()
    }

    /// Empty when there is a chosen icon: hosts prefer a name to a pixmap.
    fn icon_name(&self) -> String {
        match self.custom {
            Some(_) => String::new(),
            None => slipmat_core::APP_ID.into(),
        }
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.custom.clone().into_iter().collect()
    }

    /// The build tree's icons, so `cargo run` shows the real icon rather than
    /// a blank; an installed copy finds it in the system theme.
    fn icon_theme_path(&self) -> String {
        slipmat_core::paths::dev_icons()
            .map(|p| p.display().to_string())
            .unwrap_or_default()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "Slipmat".into(),
            description: self.summary(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.actions.send(Action::Show);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        vec![
            StandardItem {
                label: self.summary(),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            self.item("顯示 Slipmat", Action::Show),
            self.item(
                if self.now.playing { "暫停" } else { "播放" },
                Action::PlayPause,
            ),
            self.item("上一首", Action::Previous),
            self.item("下一首", Action::Next),
            MenuItem::Separator,
            self.item("結束 Slipmat", Action::Quit),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_menu_names_the_song_and_says_what_the_button_will_do() {
        let (actions, _) = unbounded_channel();
        let mut tray = Tray {
            now: Playing::default(),
            actions,
            custom: None,
        };
        assert_eq!(tray.summary(), "沒有播放中的歌曲");
        tray.show(Playing {
            title: "KICK BACK".into(),
            artist: "米津玄師".into(),
            playing: true,
        });
        assert_eq!(tray.summary(), "KICK BACK — 米津玄師");
        let labels: Vec<String> = ksni::Tray::menu(&tray)
            .into_iter()
            .filter_map(|m| match m {
                MenuItem::Standard(s) => Some(s.label),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"暫停".to_string()));
        assert!(labels.contains(&"結束 Slipmat".to_string()));
    }
}
