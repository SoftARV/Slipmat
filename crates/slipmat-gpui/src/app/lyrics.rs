// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The lyrics page: the record on the left, the words beside it, the two
//! centred together and drawn larger as the window grows.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};
use std::rc::Rc;

use gpui::{Animation, AnimationExt, ListOffset, Pixels, list};
use slipmat_core::lyrics::{GAP, LyricLine};

use super::Slipmat;
use super::parts::{OneLine, artist_link, cover, quiet};
use crate::theme::{blend, bright, dim, muted, soft};
use slipmat_core::ipc::{Request, Transport};

/// How long the lyrics take to move to the next line.
const GLIDE: std::time::Duration = std::time::Duration::from_millis(320);
/// A one-line lyric's height at scale 1: 32 of text and 10 above and below.
const LINE_PX: f32 = 52.;
/// The room the page is designed for; past it, everything grows together.
const ROOM: (f32, f32) = (1000., 640.);
/// The height under the page taken by the player bar.
const PLAYER: f32 = 96.;
/// How long a line takes to light up, or to go out.
const LIGHT: std::time::Duration = std::time::Duration::from_millis(260);

impl Slipmat {
    /// How far the list has to move to put line `target` in the middle of
    /// the column, when both are laid out and so measurable.
    fn distance_to(&self, target: usize) -> Option<Pixels> {
        let top = self.lyric_list.logical_scroll_top();
        let list_top = self.lyric_list.bounds_for_item(top.item_ix)?.top() + top.offset_in_item;
        let line = self.lyric_list.bounds_for_item(target)?;
        let middle = line.top() + line.size.height / 2.;
        Some(middle - list_top - self.lyric_list.viewport_bounds().size.height / 2.)
    }

    /// Move the lyrics a frame's worth along the glide, and ask for the next
    /// frame until it lands. Frames are asked for only while it moves.
    fn step_glide(&mut self, window: &mut gpui::Window) {
        let Some((began, total, done)) = self.glide else {
            return;
        };
        let t = (began.elapsed().as_secs_f32() / GLIDE.as_secs_f32()).min(1.);
        let want = total * gpui::ease_out_quint()(t);
        self.lyric_list.scroll_by(want - done);
        if t < 1. {
            self.glide = Some((began, total, want));
            window.request_animation_frame();
        } else {
            self.glide = None;
        }
    }

    pub(super) fn lyrics_page(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let scale = self.fit_lyrics(window);
        let at = |n: f32| px(n * scale);
        let room_h = f32::from(window.viewport_size().height) - PLAYER;
        let art = (280. * scale).min(room_h * 0.55);
        let snap = &self.state.snap;
        let source = self
            .state
            .current_lyrics()
            .filter(|l| !l.lines.is_empty())
            .map(|l| format!("Lyrics from {}", l.source))
            .unwrap_or_default();

        let record = div()
            .w(px(art))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(at(4.))
            .text_size(at(14.))
            .child(cover(snap.art_path.as_deref(), art))
            .child(
                div()
                    .pt(at(20.))
                    .text_size(at(20.))
                    .font_weight(FontWeight::EXTRA_BOLD)
                    .one_line()
                    .child(snap.title.clone()),
            )
            .child(div().flex().text_color(muted()).child(artist_link(
                "lyrics-artist",
                snap.artist.clone(),
                cx,
            )))
            .child(div().text_color(dim()).one_line().child(snap.album.clone()))
            .child(
                div()
                    .pt(at(16.))
                    .text_size(at(11.))
                    .text_color(dim())
                    .child(source),
            );

        let words: AnyElement = match self.state.current_lyrics() {
            _ if snap.title.is_empty() => quiet("Nothing playing"),
            None => quiet("Looking for lyrics…"),
            Some(l) if l.lines.is_empty() => quiet("No lyrics for this track"),
            Some(l) => {
                let lines: Rc<Vec<LyricLine>> = Rc::new(l.lines.clone());
                let synced = l.synced;
                let current = l.current(snap.position_ms);
                // Once per line: the line being sung is held in the middle
                // of the column, what was sung above it, what is coming below.
                if synced && current != self.scrolled_to {
                    let target = current.unwrap_or(0);
                    let first = self.scrolled_to.is_none();
                    self.scrolled_to = current;
                    // Glided to when the line is on screen to measure from;
                    // jumped to on arrival, or after a seek too far to see.
                    match self.distance_to(target).filter(|_| !first) {
                        Some(distance) => {
                            self.glide = Some((std::time::Instant::now(), distance, px(0.)))
                        }
                        // Jumped to: the lines above it are not measured
                        // yet, so the middle is found by counting lines of
                        // the usual height. The next line glides exactly.
                        None => {
                            self.glide = None;
                            let half = self.lyric_list.viewport_bounds().size.height / 2.;
                            if half <= px(0.) {
                                // Not laid out yet: try again next frame.
                                self.scrolled_to = None;
                                window.request_animation_frame();
                            }
                            let above = (half / at(LINE_PX)).floor() as usize;
                            self.lyric_list.scroll_to(ListOffset {
                                item_ix: target.saturating_sub(above),
                                offset_in_item: px(0.),
                            });
                        }
                    }
                }
                self.step_glide(window);
                let link = self.link.clone();
                list(self.lyric_list.clone(), move |ix, _window, _cx| {
                    let line = &lines[ix];
                    let at = line.at_ms;
                    let link = link.clone();
                    // A synced line is a place in the song: clicking it goes
                    // there.
                    div()
                        .id(("lyric", ix))
                        .when(synced, |d| {
                            d.cursor_pointer().on_click(move |_, _, _| {
                                link.send(Request::Transport(Transport::Seek { position_ms: at }))
                            })
                        })
                        .child(lyric_line(line, ix, current, synced, scale))
                        .into_any_element()
                })
                .size_full()
                .into_any_element()
            }
        };

        div()
            .size_full()
            .flex()
            .justify_center()
            .px(at(48.))
            .py(at(32.))
            .child(
                div()
                    .w_full()
                    .max_w(at(1100.))
                    .h_full()
                    .flex()
                    .flex_row()
                    .gap(at(64.))
                    .child(record)
                    .child(div().flex_1().min_w_0().h_full().child(words)),
            )
            .into_any_element()
    }

    /// The page's scale for the room the window gives it, in steps so a
    /// resize does not re-lay the lines on every pixel.
    fn fit_lyrics(&mut self, window: &gpui::Window) -> f32 {
        let size = window.viewport_size();
        let w = f32::from(size.width) - super::library::SIDEBAR;
        let h = f32::from(size.height) - PLAYER;
        let scale = ((w / ROOM.0).min(h / ROOM.1).clamp(1., 1.8) * 10.).floor() / 10.;
        if scale != self.lyric_scale {
            self.lyric_scale = scale;
            self.reset_lyrics();
        }
        scale
    }
}

/// One lyric line. The one being sung is lit whole as it starts; lines
/// further from it step down in brightness — three levels, never a ramp.
fn lyric_line(
    line: &LyricLine,
    ix: usize,
    current: Option<usize>,
    synced: bool,
    scale: f32,
) -> AnyElement {
    let text: SharedString = if line.text.is_empty() {
        GAP.into()
    } else {
        line.text.clone().into()
    };
    let base = div()
        .py(px((LINE_PX - 32.) / 2. * scale))
        .text_size(px(24. * scale))
        .line_height(px(32. * scale))
        .font_weight(FontWeight::BOLD)
        .child(text);
    // The line coming on lights over a moment and the one before it goes
    // out the same way; keyed by line, so each plays once as it changes.
    match current {
        Some(now) if ix == now => {
            return base
                .with_animation(
                    ("lyric-on", ix),
                    Animation::new(LIGHT).with_easing(gpui::ease_out_quint()),
                    |d, t| d.text_color(blend(soft(), bright(), t)),
                )
                .into_any_element();
        }
        Some(now) if synced && ix + 1 == now => {
            return base
                .with_animation(
                    ("lyric-off", ix),
                    Animation::new(LIGHT).with_easing(gpui::ease_out_quint()),
                    |d, t| d.text_color(blend(bright(), dim(), t)),
                )
                .into_any_element();
        }
        _ => {}
    }
    let colour = match current {
        _ if !synced => muted(),
        None if ix == 0 => soft(),
        Some(now) if ix == now + 1 => soft(),
        _ => dim(),
    };
    base.text_color(colour).into_any_element()
}
