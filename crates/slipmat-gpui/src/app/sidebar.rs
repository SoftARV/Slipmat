// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The places down the left: the search field at the top, the library and
//! what is playing in the middle, the account at the foot.

use gpui::prelude::FluentBuilder;
use gpui::{
    Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Rgba,
    StatefulInteractiveElement, Styled, div, px,
};
use slipmat_core::ipc::View as Section;

use super::Slipmat;
use crate::state::Place;
use crate::theme::{accent, bright, dim, muted, panel, rule, surface};

const WIDTH: f32 = 232.;

impl Slipmat {
    pub(super) fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Where the window is going counts as here, so the mark moves the
        // moment a place is clicked rather than after the page has left.
        let here = self.state.place;
        let item = |id: &'static str,
                    name: &'static str,
                    place: Place,
                    count: Option<usize>,
                    cx: &mut Context<Self>| {
            let on = here == place;
            div()
                .id(id)
                .h(px(34.))
                .pl(px(18.))
                .pr_5()
                .flex()
                .items_center()
                .justify_between()
                .border_l_2()
                .border_color(if on { accent() } else { transparent() })
                .text_color(if on { bright() } else { muted() })
                .when(on, |d| d.bg(surface()).font_weight(FontWeight::SEMIBOLD))
                .when(!on, |d| d.hover(|d| d.bg(surface()).text_color(bright())))
                .cursor_pointer()
                .child(name)
                .children(count.filter(|n| *n > 0).map(|n| {
                    div()
                        .text_color(dim())
                        .text_size(px(12.))
                        .child(n.to_string())
                }))
                .on_click(cx.listener(move |this, _, _, cx| this.go(place, cx)))
        };
        let label = |text: &'static str| {
            div()
                .px_5()
                .pt_5()
                .pb_1p5()
                .text_size(px(11.))
                .font_weight(FontWeight::BOLD)
                .text_color(dim())
                .child(text)
        };

        div()
            .w(px(WIDTH))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(panel())
            .border_r_1()
            .border_color(rule())
            .child(
                div()
                    .px_5()
                    .pt(px(22.))
                    .pb(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().w(px(22.)).h(px(3.)).bg(accent()))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .child("Slipmat"),
                    ),
            )
            .child(div().px(px(14.)).pb_2().child(self.search.clone()))
            .child(label("LIBRARY"))
            .child(item(
                "side-recent",
                "Recently Added",
                Place::Recent,
                None,
                cx,
            ))
            .child(item(
                "side-songs",
                "Songs",
                Place::Section(Section::Songs),
                None,
                cx,
            ))
            .child(item(
                "side-albums",
                "Albums",
                Place::Section(Section::Albums),
                None,
                cx,
            ))
            .child(item(
                "side-artists",
                "Artists",
                Place::Section(Section::Artists),
                None,
                cx,
            ))
            .child(item(
                "side-playlists",
                "Playlists",
                Place::Section(Section::Playlists),
                None,
                cx,
            ))
            .child(label("APPLE MUSIC"))
            .child(item(
                "side-catalog",
                "Browse & search",
                Place::Catalog,
                None,
                cx,
            ))
            .child(label("PLAYING"))
            .child(item(
                "side-queue",
                "Queue",
                Place::Queue,
                Some(self.state.queue.len()),
                cx,
            ))
            .child(item("side-lyrics", "Lyrics", Place::Lyrics, None, cx))
            // Pushed to the foot: the account is not a place in the library.
            .child(div().flex_1())
            .child(self.account_chip(cx))
    }
}

fn transparent() -> Rgba {
    Rgba {
        r: 0.,
        g: 0.,
        b: 0.,
        a: 0.,
    }
}
