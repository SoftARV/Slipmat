// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Slipmat drawn with gpui: a third client of `slipmatd`, beside the GTK app
//! and the terminal. Like the terminal it holds no player of its own — it
//! draws what the daemon says and sends it requests.

mod app;
mod art;
mod covers;
mod edit;
mod gpu;
mod icons;
mod input;
mod instance;
mod link;
mod picture;
mod settings;
mod state;
mod theme;

use gpui::{
    App, AppContext, Application, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions,
    px, size,
};

use app::{
    Back, FocusSearch, NextTrack, PlayPause, PreviousTrack, Quit, SeekBack, SeekForward,
    ShowAlbums, ShowArtists, ShowCatalog, ShowLyrics, ShowPlaylists, ShowQueue, ShowSongs, Slipmat,
    VolumeDown, VolumeUp,
};

fn main() {
    gpu::select_present_drivers();
    let _instance = match instance::claim() {
        instance::Claim::First(lock) => lock,
        instance::Claim::Raised => {
            eprintln!("slipmat-gpui: a window is already open; brought it forward");
            return;
        }
    };
    Application::new().run(|cx: &mut App| {
        // **Plain keys only outside the search field.** A binding wins over
        // typing, so without the guard a space in a query paused the music and
        // a `y` in one opened the lyrics instead of being typed.
        let player = Some("Slipmat && !SearchInput");
        let field = Some("SearchInput");
        cx.bind_keys([
            KeyBinding::new("space", PlayPause, player),
            KeyBinding::new("ctrl-right", NextTrack, None),
            KeyBinding::new("ctrl-left", PreviousTrack, None),
            KeyBinding::new("right", SeekForward, player),
            KeyBinding::new("left", SeekBack, player),
            KeyBinding::new("=", VolumeUp, player),
            KeyBinding::new("-", VolumeDown, player),
            KeyBinding::new("1", ShowSongs, player),
            KeyBinding::new("2", ShowAlbums, player),
            KeyBinding::new("3", ShowArtists, player),
            KeyBinding::new("4", ShowPlaylists, player),
            KeyBinding::new("5", ShowCatalog, player),
            KeyBinding::new("6", ShowQueue, player),
            KeyBinding::new("y", ShowLyrics, player),
            KeyBinding::new("/", FocusSearch, player),
            KeyBinding::new("ctrl-f", FocusSearch, None),
            KeyBinding::new("escape", Back, player),
            KeyBinding::new("ctrl-q", Quit, None),
            KeyBinding::new("backspace", input::Erase, field),
            KeyBinding::new("delete", input::Delete, field),
            KeyBinding::new("ctrl-backspace", input::EraseWord, field),
            KeyBinding::new("ctrl-delete", input::DeleteWord, field),
            KeyBinding::new("left", input::Left, field),
            KeyBinding::new("right", input::Right, field),
            KeyBinding::new("shift-left", input::SelectLeft, field),
            KeyBinding::new("shift-right", input::SelectRight, field),
            KeyBinding::new("ctrl-left", input::WordLeft, field),
            KeyBinding::new("ctrl-right", input::WordRight, field),
            KeyBinding::new("ctrl-shift-left", input::SelectWordLeft, field),
            KeyBinding::new("ctrl-shift-right", input::SelectWordRight, field),
            KeyBinding::new("home", input::Home, field),
            KeyBinding::new("end", input::End, field),
            KeyBinding::new("shift-home", input::SelectHome, field),
            KeyBinding::new("shift-end", input::SelectEnd, field),
            KeyBinding::new("ctrl-a", input::SelectAll, field),
            KeyBinding::new("ctrl-c", input::Copy, field),
            KeyBinding::new("ctrl-insert", input::Copy, field),
            KeyBinding::new("ctrl-x", input::Cut, field),
            KeyBinding::new("shift-delete", input::Cut, field),
            KeyBinding::new("ctrl-v", input::Paste, field),
            KeyBinding::new("shift-insert", input::Paste, field),
            KeyBinding::new("ctrl-z", input::Undo, field),
            KeyBinding::new("ctrl-shift-z", input::Redo, field),
            KeyBinding::new("ctrl-y", input::Redo, field),
            KeyBinding::new("enter", input::Submit, field),
            KeyBinding::new("escape", input::Cancel, field),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        // Closing the window ends this process, not the music: the daemon
        // plays on, and the tray brings a window back.
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1240.), px(800.)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Slipmat".into()),
                    ..Default::default()
                }),
                app_id: Some("dev.miguelrincon.Slipmat.Gpui".into()),
                window_min_size: Some(size(px(900.), px(560.))),
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Slipmat::new(window, cx)),
        );
        if let Err(err) = opened {
            eprintln!("slipmat-gpui: cannot open a window: {err}");
            cx.quit();
            return;
        }
        cx.activate(true);
    });
}
