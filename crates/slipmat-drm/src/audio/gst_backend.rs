// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! GStreamer audio backend: decrypted fMP4 through appsrc → decodebin →
//! autoaudiosink. Position queries, real pause/resume, and seeking.
//!
//! **appsrc is random-access, over the file held in memory.** A stream pushed
//! in order cannot seek: the demuxer asks for a byte it was already handed and
//! nobody kept. So the download fills a [`Held`] file, and appsrc answers each
//! read from it — waiting for the download only when a read runs ahead of it,
//! which after the first second or two of a track it never does.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use anyhow::{Context, Result};
use gstreamer::prelude::*;
use gstreamer_app::AppSrc;

use gstreamer as gst;

static GST_INIT: std::sync::Once = std::sync::Once::new();

fn ensure_gst() {
    GST_INIT.call_once(|| {
        // The audio server names the stream after this, and the daemon's
        // mixer finds the stream to set its volume by that name.
        gst::glib::set_application_name("Slipmat");
        if let Err(e) = gst::init() {
            tracing::error!(?e, "GStreamer init failed");
        }
    });
}

pub struct AudioSession {
    pipeline: gst::Pipeline,
    finished: Arc<AtomicBool>,
    held: Arc<Held>,
    duration_ms: u64,
}

/// The decrypted file so far, and the reader's place in it.
#[derive(Default)]
struct Held {
    file: Mutex<File>,
    arrived: Condvar,
}

#[derive(Default)]
struct File {
    bytes: Vec<u8>,
    /// Where appsrc reads next; moved by its `seek-data`.
    read_at: usize,
    /// Nothing more is coming: the download ended, or playback stopped.
    complete: bool,
    /// Playback stopped. The download can still end after it, and must not
    /// then start a pipeline that is already torn down.
    stopped: bool,
}

impl Held {
    fn lock(&self) -> std::sync::MutexGuard<'_, File> {
        // A panic elsewhere while holding this leaves bytes that are still fine to read.
        self.file.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn close(&self) {
        self.lock().complete = true;
        self.arrived.notify_all();
    }

    fn stop(&self) {
        self.lock().stopped = true;
        self.close();
    }

    /// Up to `len` bytes from the read position, once they are here; `None`
    /// at the end of the file.
    fn read(&self, len: usize) -> Option<Vec<u8>> {
        let mut file = self.lock();
        loop {
            let available = file.bytes.len().saturating_sub(file.read_at);
            if available >= len || (file.complete && available > 0) {
                let start = file.read_at;
                let end = start + available.min(len);
                file.read_at = end;
                return Some(file.bytes[start..end].to_vec());
            }
            if file.complete {
                return None;
            }
            file = self.arrived.wait(file).unwrap_or_else(|p| p.into_inner());
        }
    }
}

impl AudioSession {
    /// Start an output that plays whatever is pushed into the returned feed.
    pub async fn start(duration_ms: u64) -> Result<(Self, super::Feed)> {
        ensure_gst();

        let pipeline = gst::Pipeline::new();

        let appsrc = gst::ElementFactory::make("appsrc")
            .build()
            .context("appsrc")?;
        let decodebin = gst::ElementFactory::make("decodebin")
            .build()
            .context("decodebin")?;
        let audioconvert = gst::ElementFactory::make("audioconvert")
            .build()
            .context("audioconvert")?;
        let audiosink = gst::ElementFactory::make("autoaudiosink")
            .build()
            .context("autoaudiosink")?;

        pipeline.add_many([&appsrc, &decodebin, &audioconvert, &audiosink])?;
        gst::Element::link(&appsrc, &decodebin)?;
        gst::Element::link(&audioconvert, &audiosink)?;

        // decodebin pads are dynamic — link them once they appear.
        let convert = audioconvert.clone();
        decodebin.connect_pad_added(move |_, src_pad| {
            let sink_pad = match convert.static_pad("sink") {
                Some(p) => p,
                None => return,
            };
            if sink_pad.is_linked() {
                return;
            }
            if let Err(e) = src_pad.link(&sink_pad) {
                tracing::warn!(?e, "linking decodebin pad");
            }
        });

        let src = appsrc
            .dynamic_cast::<AppSrc>()
            .map_err(|_| anyhow::anyhow!("appsrc cast failed"))?;
        src.set_format(gst::Format::Bytes);
        src.set_stream_type(gstreamer_app::AppStreamType::RandomAccess);

        let held = Arc::new(Held::default());
        src.set_callbacks(
            gstreamer_app::AppSrcCallbacks::builder()
                .seek_data({
                    let held = held.clone();
                    move |_, offset| {
                        held.lock().read_at = offset as usize;
                        true
                    }
                })
                .need_data({
                    let held = held.clone();
                    move |src, len| match held.read(len as usize) {
                        Some(bytes) => {
                            let _ = src.push_buffer(gst::Buffer::from_mut_slice(bytes));
                        }
                        None => {
                            let _ = src.end_of_stream();
                        }
                    }
                })
                .build(),
        );

        // Random access needs the file's length before the pipeline starts:
        // from the download's headers, or failing that once it is all here.
        let finished = Arc::new(AtomicBool::new(false));
        let (feed, mut incoming) = super::feed();
        let starting = pipeline.clone();
        let filling = held.clone();
        let nothing_came = finished.clone();
        tokio::spawn(async move {
            let mut started = false;
            let mut start = |size: u64| {
                // Started on no bytes, typefind fails with "no data".
                if !started && size > 0 && !filling.lock().stopped {
                    started = true;
                    src.set_size(size as i64);
                    if let Err(e) = starting.set_state(gst::State::Playing) {
                        tracing::error!(?e, "starting playback");
                    }
                }
            };
            while let Some(piece) = incoming.recv().await {
                match piece {
                    super::Piece::Size(size) => {
                        // Exactly once: grown by doubling, a 40 MB track
                        // held up to 80 MB.
                        let mut file = filling.lock();
                        let want = (size as usize).saturating_sub(file.bytes.len());
                        file.bytes.reserve_exact(want);
                        drop(file);
                        start(size);
                    }
                    super::Piece::Bytes(bytes) => {
                        filling.lock().bytes.extend_from_slice(&bytes);
                        filling.arrived.notify_all();
                    }
                }
            }
            let size = filling.lock().bytes.len() as u64;
            filling.close();
            start(size);
            if !started {
                nothing_came.store(true, Ordering::Relaxed);
            }
        });

        // Watch for EOS and errors on a background thread.
        let bus = pipeline.bus().context("no bus")?;
        let fin = finished.clone();
        std::thread::spawn(move || {
            // Polled rather than waited on: a stopped pipeline posts nothing
            // more, and a blocking wait would keep this thread forever.
            while !fin.load(Ordering::Relaxed) {
                let Some(msg) = bus.timed_pop(gst::ClockTime::from_mseconds(250)) else {
                    continue;
                };
                match msg.view() {
                    gst::MessageView::Eos(..) => {
                        fin.store(true, Ordering::Relaxed);
                        break;
                    }
                    gst::MessageView::Error(err) => {
                        tracing::error!(
                            src = ?err.src().map(|s| s.name()),
                            error = %err.error(),
                            "GStreamer playback error"
                        );
                        fin.store(true, Ordering::Relaxed);
                        break;
                    }
                    // Precedes the generic "missing a plug-in" error and names the caps.
                    gst::MessageView::Element(el) => {
                        if let Some(s) = el.structure().filter(|s| s.name() == "missing-plugin") {
                            tracing::error!(detail = %s, "GStreamer has no element for this stream");
                        }
                    }
                    _ => {}
                }
            }
        });

        Ok((
            Self {
                pipeline,
                finished,
                held,
                duration_ms,
            },
            feed,
        ))
    }

    pub fn is_playing(&self) -> bool {
        !self.finished.load(Ordering::Relaxed)
            && self.pipeline.current_state().eq(&gst::State::Playing)
    }

    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }

    pub fn position_ms(&self) -> u64 {
        self.pipeline
            .query_position::<gst::ClockTime>()
            .map(|t| t.mseconds())
            .unwrap_or(0)
            .min(self.duration_ms)
    }

    /// Move to `position_ms`; the part not yet downloaded is waited for.
    pub fn seek(&self, position_ms: u64) -> bool {
        let to = gst::ClockTime::from_mseconds(position_ms.min(self.duration_ms));
        self.pipeline
            .seek_simple(gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT, to)
            .is_ok()
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration_ms
    }

    pub async fn wait(&self) -> Result<()> {
        while !self.finished.load(Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Ok(())
    }

    pub async fn stop(&self) {
        // First, so a read waiting on the download lets the pipeline stop.
        self.held.stop();
        let _ = self.pipeline.set_state(gst::State::Null);
        self.finished.store(true, Ordering::Relaxed);
    }

    pub async fn pause(&self) {
        let _ = self.pipeline.set_state(gst::State::Paused);
    }

    pub async fn resume(&self) {
        let _ = self.pipeline.set_state(gst::State::Playing);
    }
}

impl Drop for AudioSession {
    fn drop(&mut self) {
        self.held.stop();
        let _ = self.pipeline.set_state(gst::State::Null);
        self.finished.store(true, Ordering::Relaxed);
    }
}
