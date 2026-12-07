// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The player across the bottom: what is playing on the left, the transport
//! and its seek bar in the middle, lyrics, queue and volume on the right.
//!
//! **The clock sits on the bar it measures.** Elapsed on one end of the seek
//! bar and the length on the other read as one instrument; the same numbers
//! off at the far edge of the window read as a label. The bar's handle is a
//! square that grows under the pointer, so it is plainly something to take.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Bounds, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Pixels, Rgba, Stateful, Styled, canvas, div, px, relative,
};
use slipmat_core::ipc::{Request, Stage, Transport, WriteAction};
use slipmat_core::player::protocol::RepeatMode;

use super::Slipmat;
use super::parts::{OneLine, cover, icon_button, icon_toggle};
use crate::icons::{Icon, icon};
use crate::state::{Place, clock};
use crate::theme::{accent, bright, dim, muted, panel, rule};

const SIDE: f32 = 300.;

impl Slipmat {
    pub(super) fn player(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = &self.state.snap;
        let ready = matches!(self.state.stage, Stage::Ready) && !snap.title.is_empty();

        let now_playing = div()
            .w(px(SIDE))
            .flex_shrink()
            .flex()
            .items_center()
            .gap_3()
            .min_w_0()
            .child(cover(snap.art_path.as_deref(), 56.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(FontWeight::BOLD)
                            .one_line()
                            .child(if ready {
                                snap.title.clone()
                            } else {
                                "Nothing playing".into()
                            }),
                    )
                    .child(div().flex().text_color(muted()).text_size(px(12.)).child(
                        super::parts::artist_link("player-artist", snap.artist.clone(), cx),
                    ))
                    // What is actually streaming, so the quality is a fact on
                    // screen rather than a guess; AAC when the player does not say.
                    .when_some(snap.quality_kbps.filter(|_| ready), |d, kbps| {
                        let codec = snap.quality_codec.as_deref().unwrap_or("AAC");
                        d.child(
                            div()
                                .text_color(dim())
                                .text_size(px(11.))
                                .child(format!("{codec} {kbps} kbps")),
                        )
                    }),
            );

        let shuffle = snap.shuffle;
        let repeat = snap.repeat;
        let autoplay = snap.autoplay;
        let favorite = self.state.playing_is_favorite();
        let play_icon = if snap.playing {
            Icon::Pause
        } else {
            Icon::Play
        };
        let transport = div()
            .flex()
            .items_center()
            .gap_3p5()
            .child(icon_toggle(
                "favorite",
                Icon::Star,
                favorite,
                "Favourite",
                cx,
                move |this, cx| this.set_favorite(!favorite, cx),
            ))
            .child(icon_toggle(
                "shuffle",
                Icon::Shuffle,
                shuffle,
                "Shuffle",
                cx,
                move |this, _| this.transport(Transport::SetShuffle { shuffle: !shuffle }),
            ))
            .child(icon_button("prev", Icon::Previous, false, cx, |this| {
                this.transport(Transport::Previous)
            }))
            .child(icon_button("play", play_icon, true, cx, |this| {
                this.transport(Transport::PlayPause)
            }))
            .child(icon_button("next", Icon::Next, false, cx, |this| {
                this.transport(Transport::Next)
            }))
            .child(icon_toggle(
                "repeat",
                if repeat == RepeatMode::One {
                    Icon::RepeatOne
                } else {
                    Icon::Repeat
                },
                repeat != RepeatMode::None,
                "Repeat",
                cx,
                move |this, _| {
                    let mode = match repeat {
                        RepeatMode::None => RepeatMode::All,
                        RepeatMode::All => RepeatMode::One,
                        RepeatMode::One => RepeatMode::None,
                    };
                    this.transport(Transport::SetRepeat { mode })
                },
            ))
            .child(icon_toggle(
                "autoplay",
                Icon::Autoplay,
                autoplay,
                "Autoplay: similar songs when the queue ends",
                cx,
                move |this, _| {
                    this.transport(Transport::SetAutoplay {
                        autoplay: !autoplay,
                    })
                },
            ));

        let time = |text: String| {
            div()
                .w(px(38.))
                .flex_shrink_0()
                .text_size(px(11.))
                .text_color(dim())
                .child(text)
        };
        let seek = div()
            .w_full()
            .flex()
            .items_center()
            .gap_2p5()
            .child(time(clock(snap.position_ms)).flex().justify_end())
            .child(
                bar(
                    "seek",
                    self.state.progress(),
                    self.seek_bounds.clone(),
                    accent(),
                    true,
                )
                .flex_1()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, _| this.seek_to_click(event)),
                ),
            )
            .child(time(clock(snap.duration_ms)));

        let middle = div()
            .flex_1()
            .max_w(px(620.))
            .flex()
            .flex_col()
            .items_center()
            .gap_2p5()
            .child(transport)
            .child(seek);

        let here = self.state.place;
        let extras = div()
            .w(px(SIDE))
            .flex_shrink()
            .flex()
            .items_center()
            .justify_end()
            .gap_1p5()
            .child(icon_toggle(
                "to-lyrics",
                Icon::Lyrics,
                here == Place::Lyrics,
                "Lyrics",
                cx,
                |this, cx| this.go(Place::Lyrics, cx),
            ))
            .child(icon_toggle(
                "to-queue",
                Icon::Queue,
                here == Place::Queue,
                "Queue",
                cx,
                |this, cx| this.go(Place::Queue, cx),
            ))
            .child(div().pl_2().child(icon(Icon::Volume, 16., muted())))
            .child(
                bar(
                    "volume",
                    snap.volume as f32,
                    self.volume_bounds.clone(),
                    muted(),
                    false,
                )
                .w(px(96.))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, _| this.volume_to_click(event)),
                ),
            );

        div()
            .flex_shrink_0()
            .h(px(92.))
            .px(px(22.))
            .flex()
            .items_center()
            .justify_between()
            .gap_6()
            .bg(panel())
            .border_t_1()
            .border_color(rule())
            .text_color(bright())
            .child(now_playing)
            .child(middle)
            .child(extras)
    }
}

impl Slipmat {
    /// Star or unstar the song playing. The daemon picks the route: REST to
    /// add, MusicKit to take away.
    fn set_favorite(&mut self, favorite: bool, cx: &mut Context<Self>) {
        let Some(id) = self.state.snap.track_id.clone() else {
            return;
        };
        self.send(Request::Write {
            kind: Default::default(),
            action: if favorite {
                WriteAction::Favorite
            } else {
                WriteAction::Unfavorite
            },
            id: id.clone(),
        });
        self.state.starred.insert(id, favorite);
        // Sent, not done: Apple only promises to get to it.
        self.say(
            if favorite {
                "Favouriting…"
            } else {
                "Removing favourite…"
            },
            cx,
        );
    }
}

/// A thin bar that is also a target: three pixels drawn, fourteen to hit.
/// With `handle`, a square sits at the fill's end and grows under the pointer.
/// Where it was laid out goes into `bounds`, so a click can become a value.
fn bar(
    id: &'static str,
    fraction: f32,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    fill: Rgba,
    handle: bool,
) -> Stateful<gpui::Div> {
    let group = format!("bar-{id}");
    div()
        .id(id)
        .group(group.clone())
        .relative()
        .h(px(16.))
        .flex()
        .items_center()
        .cursor_pointer()
        .child(
            div()
                .w_full()
                .h(px(3.))
                .bg(rule())
                .flex()
                .items_center()
                .child(div().h_full().w(relative(fraction.clamp(0., 1.))).bg(fill))
                .when(handle, |d| {
                    d.child(
                        div()
                            .size(px(9.))
                            .ml(px(-4.))
                            .flex_shrink_0()
                            .bg(bright())
                            .group_hover(group, |s| s.size(px(13.)).ml(px(-6.))),
                    )
                }),
        )
        .child(
            canvas(move |b, _, _| bounds.set(Some(b)), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
}
