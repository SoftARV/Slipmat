// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Small pieces drawn in more than one place.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use gpui::{AnimationExt, ObjectFit, StyledImage, img};

use super::Slipmat;
use crate::icons::{Icon, icon};
use crate::theme::{accent, base, bright, dim, muted, surface};

pub(super) fn quiet(text: &'static str) -> AnyElement {
    div()
        .pt_8()
        .text_color(dim())
        .text_size(px(15.))
        .child(text)
        .into_any_element()
}

/// An artist's name that opens their page. Its own click, so in a row it
/// opens the artist rather than playing the song.
pub(super) fn artist_link(
    id: impl Into<gpui::ElementId>,
    name: impl Into<gpui::SharedString>,
    cx: &mut Context<Slipmat>,
) -> gpui::Stateful<gpui::Div> {
    let name: gpui::SharedString = name.into();
    let wanted = name.to_string();
    div()
        .id(id)
        .min_w_0()
        .cursor_pointer()
        .hover(|d| d.text_color(bright()))
        .one_line()
        .child(name)
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            this.open_artist(wanted.clone(), cx);
        }))
}

/// The cover, square, or a flat block where there is none.
pub(super) fn cover(path: Option<&str>, size: f32) -> AnyElement {
    art_square(path.map(std::path::PathBuf::from), size)
}

/// How long a cover takes to fade in when it arrives or changes.
const FADE: std::time::Duration = std::time::Duration::from_millis(220);

/// A square transport button. The primary one is a solid accent block.
pub(super) fn icon_button(
    id: &'static str,
    shape: Icon,
    primary: bool,
    cx: &mut Context<Slipmat>,
    act: impl Fn(&mut Slipmat) + 'static,
) -> impl IntoElement {
    let side = if primary { 40. } else { 34. };
    div()
        .id(id)
        .size(px(side))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .when(primary, |d| d.bg(accent()))
        .when(!primary, |d| d.hover(|d| d.bg(surface())))
        .child(icon(
            shape,
            if primary { 14. } else { 13. },
            if primary { base() } else { muted() },
        ))
        .on_click(cx.listener(move |this, _, _, _| act(this)))
}

/// A small icon button that is lit when what it stands for is on — a mode,
/// or the page it leads to being the one on screen.
pub(super) fn icon_toggle(
    id: &'static str,
    shape: Icon,
    on: bool,
    label: &'static str,
    cx: &mut Context<Slipmat>,
    act: impl Fn(&mut Slipmat, &mut Context<Slipmat>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .size(px(34.))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|d| d.bg(surface()))
        .tooltip(move |_, cx| cx.new(|_| Tip(label)).into())
        .child(icon(shape, 16., if on { accent() } else { muted() }))
        .on_click(cx.listener(move |this, _, _, cx| act(this, cx)))
}

/// A word under the pointer, for an icon that says nothing on its own.
pub(super) struct Tip(pub(super) &'static str);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .bg(crate::theme::panel())
            .border_1()
            .border_color(crate::theme::rule())
            .text_size(px(11.))
            .text_color(bright())
            .font_family(crate::theme::FONT)
            .child(self.0)
    }
}

/// One line of text, cut with an ellipsis.
///
/// **Not `truncate()`.** That sets no-wrap, and gpui caches a no-wrap text's
/// first measurement — taken before the column's width is known, so with no
/// width to cut to — and reuses it once the width arrives: the text ran on
/// under the next column with no ellipsis. A one-line clamp is measured again
/// whenever its width changes, and cuts where it should.
pub(super) trait OneLine: Styled + Sized {
    fn one_line(self) -> Self {
        self.text_ellipsis().line_clamp(1)
    }
}

impl<E: Styled> OneLine for E {}

/// A cover from a file on disk, or a flat block of the same size while it is
/// on its way. Square, as every picture here is.
///
/// **It fades in.** A cover that landed or changed used to replace its block
/// in one frame, which read as the page jumping. Keyed by the file, so a new
/// record fades in once and an unchanged one never fades again.
pub(super) fn art_square(path: Option<std::path::PathBuf>, size: f32) -> AnyElement {
    match path {
        Some(path) => {
            let key = gpui::ElementId::Name(path.to_string_lossy().into_owned().into());
            img(path)
                .size(px(size))
                .flex_shrink_0()
                .object_fit(ObjectFit::Cover)
                .with_animation(
                    key,
                    gpui::Animation::new(FADE).with_easing(gpui::ease_out_quint()),
                    |img, t| img.opacity(t),
                )
                .into_any_element()
        }
        None => div()
            .size(px(size))
            .flex_shrink_0()
            .bg(surface())
            .into_any_element(),
    }
}

/// A button with a word on it, and an icon before the word if it has one.
/// The primary one is a solid accent block; the other a solid neutral one.
pub(super) fn label_button(
    id: &'static str,
    shape: Option<Icon>,
    label: &'static str,
    primary: bool,
    cx: &mut Context<Slipmat>,
    act: impl Fn(&mut Slipmat, &mut Context<Slipmat>) + 'static,
) -> impl IntoElement {
    let ink = if primary { base() } else { bright() };
    div()
        .id(id)
        .h(px(36.))
        .px_5()
        .flex()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ink)
        .bg(if primary { accent() } else { surface() })
        .when_some(shape, |d, shape| d.child(icon(shape, 11., ink)))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| act(this, cx)))
}
