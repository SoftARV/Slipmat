// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Covers for the grid, fetched as tiles come into view.
//!
//! **Asked for by what is drawn.** A tile that is drawn asks for its cover; if
//! core's disk cache has it, it is there at once, otherwise it is fetched on
//! this client's own runtime and the frame is redrawn when it lands. The cache
//! is shared with the daemon and the GUI, at the GUI's tile size, so a cover
//! either has already fetched costs nothing here.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use slipmat_core::artwork;
use slipmat_core::music::types::Artwork;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// The GUI's grid size, so the two clients share one file per cover.
const SIZE: u32 = 400;
/// Covers in flight at once: a screen fills quickly, and Apple's image
/// servers do not see a scraper.
const CONCURRENT: usize = 6;

enum Slot {
    Asked,
    Ready(String),
    Missing,
}

#[derive(Default)]
struct Store {
    slots: HashMap<String, Slot>,
    landed: Option<UnboundedSender<(String, Option<String>)>>,
    limit: Option<Rc<tokio::sync::Semaphore>>,
}

thread_local! {
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

/// Start fetching. The receiver says a cover arrived and the frame is worth
/// redrawing; `land` files it. Must be called inside the tokio runtime.
pub fn start() -> UnboundedReceiver<(String, Option<String>)> {
    let (tx, rx) = unbounded_channel();
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        s.landed = Some(tx);
        s.limit = Some(Rc::new(tokio::sync::Semaphore::new(CONCURRENT)));
    });
    rx
}

/// The cover's file if it is on disk; otherwise it is asked for once, and the
/// tile shows a placeholder until it lands.
pub fn path(art: Option<&Artwork>) -> Option<String> {
    let art = art?;
    let key = art.cache_key();
    STORE.with(|s| {
        let mut s = s.borrow_mut();
        match s.slots.get(&key) {
            Some(Slot::Ready(path)) => return Some(path.clone()),
            Some(Slot::Asked | Slot::Missing) => return None,
            None => {}
        }
        if let Some(path) = artwork::cache_path(art, SIZE).filter(|p| p.is_file()) {
            let path = path.to_string_lossy().into_owned();
            s.slots.insert(key, Slot::Ready(path.clone()));
            return Some(path);
        }
        let (Some(landed), Some(limit)) = (s.landed.clone(), s.limit.clone()) else {
            s.slots.insert(key, Slot::Missing);
            return None;
        };
        s.slots.insert(key.clone(), Slot::Asked);
        let art = art.clone();
        tokio::task::spawn_local(async move {
            let Ok(_permit) = limit.acquire().await else {
                return;
            };
            // A cover that will not come is a placeholder, not an error.
            let path = artwork::fetch(art, SIZE)
                .await
                .ok()
                .map(|p| p.to_string_lossy().into_owned());
            let _ = landed.send((key, path));
        });
        None
    })
}

/// File a cover that arrived, or could not be had.
pub fn land(key: String, path: Option<String>) {
    STORE.with(|s| {
        s.borrow_mut()
            .slots
            .insert(key, path.map_or(Slot::Missing, Slot::Ready));
    });
}
