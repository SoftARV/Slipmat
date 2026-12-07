// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Making playlists and putting songs in them.
//!
//! Both are documented REST writes, so unlike removing from the library they
//! need no MusicKit. Apple answers them before they are visible in a re-read,
//! so the daemon says "added" once Apple accepts, and refreshes the library so
//! the playlist itself catches up on its own.

use std::rc::Rc;

use slipmat_core::ipc::{Event, PlaylistChoice};

use crate::serve::Daemon;

/// The library playlists songs can go into, most recently changed first —
/// the one just added to is the likeliest next.
pub fn editable(daemon: &Daemon) -> Event {
    let model = daemon.model.borrow();
    let mut mine: Vec<_> = model
        .library
        .playlists
        .iter()
        .filter(|p| p.can_edit)
        .collect();
    mine.sort_by(|a, b| b.last_modified.cmp(&a.last_modified));
    Event::EditablePlaylists {
        playlists: mine
            .into_iter()
            .map(|p| PlaylistChoice {
                id: p.id.clone(),
                name: p.name.clone(),
            })
            .collect(),
    }
}

pub fn create(daemon: &Rc<Daemon>, name: String, ids: Vec<String>) {
    let name = name.trim().to_owned();
    if name.is_empty() {
        daemon.publish(Event::Error {
            detail: "A playlist needs a name".into(),
        });
        return;
    }
    let Some(client) = signed_in(daemon) else {
        return;
    };
    let daemon = daemon.clone();
    tokio::task::spawn_local(async move {
        match client.create_playlist(&name, &ids).await {
            Ok(id) => {
                tracing::info!(%id, songs = ids.len(), "playlist created");
                done(&daemon, format!("Created “{name}”"));
            }
            Err(err) => failed(&daemon, "creating a playlist", err),
        }
    });
}

pub fn add(daemon: &Rc<Daemon>, playlist: String, name: String, ids: Vec<String>) {
    if ids.is_empty() {
        return;
    }
    let Some(client) = signed_in(daemon) else {
        return;
    };
    let daemon = daemon.clone();
    tokio::task::spawn_local(async move {
        match client.add_to_playlist(&playlist, &ids).await {
            Ok(()) => {
                tracing::info!(%playlist, songs = ids.len(), "added to playlist");
                let what = match ids.len() {
                    1 => "1 song".to_owned(),
                    n => format!("{n} songs"),
                };
                done(&daemon, format!("Added {what} to “{name}”"));
            }
            Err(err) => failed(&daemon, "adding to a playlist", err),
        }
    });
}

fn signed_in(daemon: &Daemon) -> Option<slipmat_core::music::client::Client> {
    let client = daemon.client();
    if client.is_none() {
        daemon.publish(Event::Error {
            detail: "Not signed in yet".into(),
        });
    }
    client
}

fn done(daemon: &Rc<Daemon>, text: String) {
    daemon.publish(Event::Notice { text });
    crate::serve::refresh_library(daemon);
}

fn failed(daemon: &Daemon, what: &str, err: anyhow::Error) {
    tracing::warn!(?err, what, "playlist write failed");
    daemon.publish(Event::Error {
        detail: format!("{err}"),
    });
}
