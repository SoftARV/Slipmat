// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! GStreamer audio backend: feeds decrypted fMP4 through appsrc → decodebin →
//! autoaudiosink. Position queries, real pause/resume, and a path to gapless.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result};
use gstreamer::prelude::*;
use gstreamer_app::AppSrc;

use gstreamer as gst;

static GST_INIT: std::sync::Once = std::sync::Once::new();

fn ensure_gst() {
    GST_INIT.call_once(|| {
        if let Err(e) = gst::init() {
            tracing::error!(?e, "GStreamer init failed");
        }
    });
}

pub struct AudioSession {
    pipeline: gst::Pipeline,
    finished: Arc<AtomicBool>,
    duration_ms: u64,
}

impl AudioSession {
    pub async fn play(data: Vec<u8>, duration_ms: u64) -> Result<Self> {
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
        src.set_size(data.len() as i64);

        let buf = gst::Buffer::from_slice(data);
        src.push_buffer(buf).context("pushing buffer")?;
        src.end_of_stream().context("eos")?;

        pipeline
            .set_state(gst::State::Playing)
            .context("set Playing")?;

        let finished = Arc::new(AtomicBool::new(false));

        // Watch for EOS and errors on a background thread.
        let bus = pipeline.bus().context("no bus")?;
        let fin = finished.clone();
        std::thread::spawn(move || {
            for msg in bus.iter_timed(gst::ClockTime::NONE) {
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
                    _ => {}
                }
            }
        });

        Ok(Self {
            pipeline,
            finished,
            duration_ms,
        })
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

    pub async fn wait(&self) -> Result<()> {
        while !self.finished.load(Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Ok(())
    }

    pub async fn stop(&self) {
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
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}
