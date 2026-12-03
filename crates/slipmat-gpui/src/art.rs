// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Covers for the lists, fetched as rows come into view.
//!
//! **Asked for by what is drawn, not by what is loaded.** A library is a
//! thousand songs and a few hundred covers; fetching them all up front is a
//! few hundred requests for rows nobody scrolls to. A row asks when it is
//! drawn, the request goes to a small tokio runtime on its own thread (core's
//! fetch is reqwest, which needs one, and gpui is not tokio), and the row is
//! redrawn when the file lands. The disk cache is core's, shared with the
//! daemon and the GTK client, so a cover any of them fetched is already here.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use slipmat_core::artwork;
use slipmat_core::music::types::Artwork;

/// Covers in flight at once. Enough to fill a screen of rows quickly, few
/// enough not to look like a scraper to Apple's image servers.
const CONCURRENT: usize = 6;

/// The two sizes drawn: a row's thumbnail and a grid tile, both at twice
/// their size on screen so they stay sharp on a scaled display.
pub const THUMB: u32 = 96;
pub const TILE: u32 = 400;

enum Slot {
    Asked,
    Ready(PathBuf),
    Missing,
}

pub struct Art {
    slots: HashMap<(String, u32), Slot>,
    ask: Option<tokio::sync::mpsc::UnboundedSender<(Artwork, u32)>>,
}

/// A cover that arrived, or could not be had.
pub struct Landed {
    key: (String, u32),
    path: Option<PathBuf>,
}

impl Art {
    /// Start the fetching thread. Returns the store and the stream of
    /// arrivals the window listens to.
    pub fn start() -> (Self, UnboundedReceiver<Landed>) {
        let (landed_tx, landed_rx) = unbounded();
        let (ask_tx, ask_rx) = tokio::sync::mpsc::unbounded_channel();
        let started = std::thread::Builder::new()
            .name("artwork".into())
            .spawn(move || fetch_loop(ask_rx, landed_tx))
            .is_ok();
        let art = Self {
            slots: HashMap::new(),
            ask: started.then_some(ask_tx),
        };
        (art, landed_rx)
    }

    /// The cover's file if it is on disk; otherwise it is asked for, and the
    /// caller draws a placeholder until `land` says it arrived.
    pub fn path(&mut self, art: Option<&Artwork>, size: u32) -> Option<PathBuf> {
        let art = art?;
        let key = (art.cache_key(), size);
        match self.slots.get(&key) {
            Some(Slot::Ready(path)) => return Some(path.clone()),
            Some(Slot::Asked | Slot::Missing) => return None,
            None => {}
        }
        if let Some(path) = artwork::cache_path(art, size).filter(|p| p.is_file()) {
            self.slots.insert(key, Slot::Ready(path.clone()));
            return Some(path);
        }
        let asked = self
            .ask
            .as_ref()
            .is_some_and(|ask| ask.send((art.clone(), size)).is_ok());
        self.slots
            .insert(key, if asked { Slot::Asked } else { Slot::Missing });
        None
    }

    pub fn land(&mut self, landed: Landed) {
        let slot = landed.path.map_or(Slot::Missing, Slot::Ready);
        self.slots.insert(landed.key, slot);
    }
}

fn fetch_loop(
    mut ask: tokio::sync::mpsc::UnboundedReceiver<(Artwork, u32)>,
    landed: UnboundedSender<Landed>,
) {
    let Ok(runtime) = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    else {
        return;
    };
    runtime.block_on(async move {
        let limit = Arc::new(tokio::sync::Semaphore::new(CONCURRENT));
        while let Some((art, size)) = ask.recv().await {
            let Ok(permit) = limit.clone().acquire_owned().await else {
                return;
            };
            let landed = landed.clone();
            tokio::spawn(async move {
                let key = (art.cache_key(), size);
                // A cover that will not come is a placeholder, not an error:
                // there is nothing anyone could do about it.
                let path = artwork::fetch(art, size).await.ok();
                let _ = landed.unbounded_send(Landed { key, path });
                drop(permit);
            });
        }
    });
}
