// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the FairPlay player cannot say about a track.
//!
//! MusicKit reports a queue item with its title, artist, album and artwork;
//! the FairPlay player knows catalog ids and nothing else. Without this every
//! client shows "Nothing playing" over a song that is audibly playing, and
//! MPRIS has nothing to put in the shell.
//!
//! So the daemon learns the metadata when a queue is set — the library first,
//! which is free, then one catalog request for whatever the library did not
//! have — and writes it onto every item the player reports.
//!
//! Autoplay is the other thing MusicKit did for us: once the last track of a
//! queue starts, more is asked for and added behind it, so the player's own
//! advance carries on into it.

use std::collections::HashMap;
use std::rc::Rc;

use slipmat_core::music::types::Track;
use slipmat_core::player::protocol::{Event as PlayerEvent, Item};

use crate::serve::Daemon;

pub type Known = HashMap<String, Item>;

/// Learn what a new queue's tracks are, so its items can be named.
pub fn learn_queue(daemon: &Rc<Daemon>, ids: &[String]) {
    let missing: Vec<String> = {
        let model = daemon.model.borrow();
        let mut known = daemon.fairplay_known.borrow_mut();
        for track in &model.library.tracks {
            if let Some(id) = &track.catalog_id
                && ids.contains(id)
            {
                known.entry(id.clone()).or_insert_with(|| item(id, track));
            }
        }
        ids.iter()
            .filter(|id| !known.contains_key(*id))
            .cloned()
            .collect()
    };
    if missing.is_empty() {
        return;
    }
    let Some(client) = daemon.client() else {
        tracing::warn!(
            missing = missing.len(),
            "no API client to name FairPlay tracks"
        );
        return;
    };
    let daemon = daemon.clone();
    tokio::task::spawn_local(async move {
        match client.songs(&missing).await {
            Ok(tracks) => {
                tracing::debug!(
                    asked = missing.len(),
                    got = tracks.len(),
                    "named FairPlay tracks"
                );
                let mut known = daemon.fairplay_known.borrow_mut();
                for track in &tracks {
                    if let Some(id) = &track.catalog_id {
                        known.insert(id.clone(), item(id, track));
                    }
                }
            }
            Err(err) => tracing::warn!(?err, "naming FairPlay tracks"),
        }
        rename_model(&daemon);
        crate::serve::metadata_arrived(&daemon);
    });
}

/// With autoplay on and the last track playing, add more behind it.
pub fn maybe_autoplay(daemon: &Rc<Daemon>) {
    let seed = {
        let model = daemon.model.borrow();
        let player = &model.player;
        let last = player.queue.len().checked_sub(1);
        // Repeat already says what comes after the last track.
        let repeating = player.repeat != slipmat_core::player::protocol::RepeatMode::None;
        if !player.autoplay || repeating || last != Some(player.queue_position) {
            return;
        }
        player.queue.last().and_then(|item| item.catalog_id.clone())
    };
    let Some(seed) = seed else { return };
    if daemon.autoplay_seed.borrow().as_deref() == Some(seed.as_str()) {
        return;
    }
    let Some(client) = daemon.client() else {
        return;
    };
    *daemon.autoplay_seed.borrow_mut() = Some(seed.clone());
    let daemon = daemon.clone();
    tokio::task::spawn_local(async move {
        let (tracks, source) = match client.autoplay_after(&seed).await {
            Ok(found) => found,
            Err(err) => {
                tracing::warn!(?err, "autoplay found nothing to carry on with");
                return;
            }
        };
        let queued: Vec<String> = {
            let model = daemon.model.borrow();
            model
                .player
                .queue
                .iter()
                .filter_map(|i| i.catalog_id.clone())
                .collect()
        };
        let ids: Vec<String> = tracks
            .iter()
            .filter_map(|t| t.catalog_id.clone())
            .filter(|id| !queued.contains(id))
            .collect();
        tracing::info!(source, added = ids.len(), "autoplay");
        if ids.is_empty() {
            return;
        }
        {
            let mut known = daemon.fairplay_known.borrow_mut();
            for track in &tracks {
                if let Some(id) = &track.catalog_id {
                    known.insert(id.clone(), item(id, track));
                }
            }
        }
        if let Some(fp) = &*daemon.fairplay.borrow() {
            use slipmat_core::player::fairplay::FairPlayCommand;
            fp.send(FairPlayCommand::Enqueue {
                catalog_ids: ids,
                next: false,
            });
        }
    });
}

/// Name the items in an event from the player, in place.
pub fn name(known: &Known, event: &mut PlayerEvent) {
    match event {
        PlayerEvent::NowPlaying { item, queue } => {
            if let Some(item) = item {
                fill(known, item);
            }
            queue.items.iter_mut().for_each(|i| fill(known, i));
        }
        PlayerEvent::Queue(queue) => queue.items.iter_mut().for_each(|i| fill(known, i)),
        _ => {}
    }
}

/// The items already in the model, once a catalog answer arrives after them.
fn rename_model(daemon: &Daemon) {
    let known = daemon.fairplay_known.borrow();
    let mut model = daemon.model.borrow_mut();
    let player = &mut model.player;
    if let Some(item) = player.now_playing.as_mut() {
        fill(&known, item);
    }
    player.queue.iter_mut().for_each(|i| fill(&known, i));
}

fn fill(known: &Known, item: &mut Item) {
    let Some(found) = item.catalog_id.as_ref().and_then(|id| known.get(id)) else {
        return;
    };
    if item.title.is_empty() {
        item.title.clone_from(&found.title);
        item.artist.clone_from(&found.artist);
        item.album.clone_from(&found.album);
        item.track_number = found.track_number;
        item.artwork_template.clone_from(&found.artwork_template);
    }
    if item.duration_ms == 0 {
        item.duration_ms = found.duration_ms;
    }
}

fn item(id: &str, track: &Track) -> Item {
    Item {
        catalog_id: Some(id.to_owned()),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        duration_ms: track.duration_ms,
        track_number: track.track_number,
        artwork_template: track.artwork.as_ref().map(|a| a.template().to_owned()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bare_item_takes_its_name_and_keeps_its_own_duration() {
        let mut known = Known::new();
        known.insert(
            "1".into(),
            Item {
                catalog_id: Some("1".into()),
                title: "群青".into(),
                artist: "YOASOBI".into(),
                duration_ms: 248_000,
                ..Default::default()
            },
        );
        let mut bare = Item {
            catalog_id: Some("1".into()),
            duration_ms: 248_444,
            ..Default::default()
        };
        fill(&known, &mut bare);
        assert_eq!(bare.title, "群青");
        assert_eq!(bare.artist, "YOASOBI");
        assert_eq!(bare.duration_ms, 248_444);
    }

    #[test]
    fn an_unknown_item_is_left_alone() {
        let mut bare = Item {
            catalog_id: Some("2".into()),
            ..Default::default()
        };
        fill(&Known::new(), &mut bare);
        assert!(bare.title.is_empty());
    }
}
