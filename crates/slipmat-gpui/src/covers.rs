// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The decoded pictures kept in memory, within a budget.
//!
//! gpui keeps every image `img` ever decoded, in its global asset cache and
//! in the GPU atlas, for the life of the app. A 400 px tile is 640 KB
//! decoded, so scrolling a few hundred albums grew the window by hundreds of
//! megabytes that nothing gave back. This cache holds what was drawn most
//! recently up to [`BUDGET`] and drops the rest from memory and the atlas;
//! a cover scrolled back to is decoded again from the file on disk, which is
//! a few milliseconds.

use std::collections::HashMap;
use std::sync::Arc;

use futures::FutureExt;
use gpui::{
    App, AppContext, Asset, Entity, ImageCacheError, ImageCacheItem, ImgResourceLoader,
    RenderImage, Resource, Window,
};

/// Decoded bytes kept: about eighty grid tiles, several screens of them.
const BUDGET: usize = 48 << 20;
/// Loads since an image was last drawn before it may go. Anything drawn in
/// the frame being painted is far newer than this, so it is never dropped
/// from under its own sprite.
const SPARED: u64 = 400;

pub struct Covers {
    items: HashMap<Resource, Entry>,
    /// Counts loads: a draw's place in time, without a clock.
    tick: u64,
    bytes: usize,
}

struct Entry {
    item: ImageCacheItem,
    drawn: u64,
    /// Counted once it has loaded; 0 until then.
    bytes: usize,
}

impl Covers {
    pub fn new(cx: &mut App) -> Entity<Self> {
        let covers = cx.new(|_| Self {
            items: HashMap::new(),
            tick: 0,
            bytes: 0,
        });
        cx.observe_release(&covers, |covers, cx| {
            for (_, mut entry) in covers.items.drain() {
                if let Some(Ok(image)) = entry.item.get() {
                    cx.drop_image(image, None);
                }
            }
        })
        .detach();
        covers
    }

    fn evict(&mut self, window: &mut Window, cx: &mut App) {
        while self.bytes > BUDGET {
            let oldest = self
                .items
                .iter()
                .filter(|(_, e)| e.bytes > 0 && e.drawn + SPARED < self.tick)
                .min_by_key(|(_, e)| e.drawn)
                .map(|(r, _)| r.clone());
            let Some(resource) = oldest else { return };
            if let Some(mut entry) = self.items.remove(&resource) {
                self.bytes -= entry.bytes;
                if let Some(Ok(image)) = entry.item.get() {
                    cx.drop_image(image, Some(window));
                }
            }
        }
    }
}

fn decoded_bytes(image: &RenderImage) -> usize {
    (0..image.frame_count())
        .map(|i| {
            let size = image.size(i);
            size.width.0.max(0) as usize * size.height.0.max(0) as usize * 4
        })
        .sum()
}

impl gpui::ImageCache for Covers {
    fn load(
        &mut self,
        resource: &Resource,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Result<Arc<RenderImage>, ImageCacheError>> {
        self.tick += 1;
        if let Some(entry) = self.items.get_mut(resource) {
            entry.drawn = self.tick;
            let got = entry.item.get();
            if entry.bytes == 0
                && let Some(Ok(image)) = &got
            {
                entry.bytes = decoded_bytes(image).max(1);
                self.bytes += entry.bytes;
                self.evict(window, cx);
            }
            return got;
        }

        let loading = ImgResourceLoader::load(resource.clone(), cx);
        let task = cx.background_executor().spawn(loading).shared();
        self.items.insert(
            resource.clone(),
            Entry {
                item: ImageCacheItem::Loading(task.clone()),
                drawn: self.tick,
                bytes: 0,
            },
        );
        let view = window.current_view();
        window
            .spawn(cx, async move |cx| {
                _ = task.await;
                cx.on_next_frame(move |_, cx| cx.notify(view));
            })
            .detach();
        None
    }
}
