// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Putting songs in the queue without playing them: the menu a right-click on
//! a song opens, the page's own button, and the line that says it happened.
//!
//! **An insert, never a new queue.** Both go out as `Request::Enqueue`, which
//! the daemon turns into MusicKit's own `playNext` / `playLater`: rebuilding
//! the queue to add a song would restart the track and lose the gapless
//! buffer (rule 3).

use std::time::Duration;

use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, anchored, deferred, div, px,
};
use slipmat_core::ipc::Request;

use super::Slipmat;
use super::parts::{OneLine, Tip};
use crate::icons::{Icon, icon};
use crate::theme::{bright, muted, panel, rule, surface};

/// The group a song row's hover-only buttons answer to.
pub(super) const ROW_GROUP: &str = "song-row";

/// How long the confirmation stays: long enough to read a title.
const SAID_FOR: Duration = Duration::from_millis(2600);
/// The player's height, which the confirmation sits just above.
const ABOVE_PLAYER: f32 = 92. + 14.;

/// A song's menu, open where it was right-clicked.
pub(super) struct RowMenu {
    at: Point<Pixels>,
    id: String,
    title: String,
}

impl Slipmat {
    /// Right-click on row `ix` of the list on screen.
    pub(super) fn open_row_menu(&mut self, ix: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        if let Some((id, title)) = self.streamable(ix, cx) {
            self.row_menu = Some(RowMenu { at, id, title });
            cx.notify();
        }
    }

    /// Row `ix`'s song, next or at the end: the buttons a row shows on hover.
    fn enqueue_row(&mut self, ix: usize, next: bool, cx: &mut Context<Self>) {
        if let Some((id, title)) = self.streamable(ix, cx) {
            self.enqueue(vec![id], &title, next, cx);
        }
    }

    /// Row `ix`'s id and title, or a word that it cannot be streamed.
    fn streamable(&mut self, ix: usize, cx: &mut Context<Self>) -> Option<(String, String)> {
        let entry = self.state.list().get(ix)?;
        match entry.catalog_id() {
            Some(id) => Some((id.to_owned(), entry.title().to_owned())),
            None => {
                self.say("Apple cannot stream this one", cx);
                None
            }
        }
    }

    /// Play next and add to the queue, as two buttons a song row shows while
    /// the pointer is over it: the same as its right-click menu, in sight.
    pub(super) fn queue_buttons(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let button = |key: &'static str,
                      shape: Icon,
                      label: &'static str,
                      next: bool,
                      cx: &mut Context<Self>| {
            div()
                .id((key, ix))
                .size(px(28.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|d| d.bg(surface()))
                .tooltip(move |_, cx| cx.new(|_| Tip(label)).into())
                .child(icon(shape, 14., muted()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.enqueue_row(ix, next, cx);
                }))
        };
        div()
            .flex()
            .flex_shrink_0()
            .gap_1()
            .opacity(0.)
            .group_hover(ROW_GROUP, |s| s.opacity(1.))
            .child(button("row-next", Icon::PlayNext, "Play Next", true, cx))
            .child(button("row-later", Icon::Queue, "Add to Queue", false, cx))
            .into_any_element()
    }

    /// Every song on the open album or playlist: next, or after what is
    /// queued.
    pub(super) fn enqueue_page(&mut self, next: bool, cx: &mut Context<Self>) {
        let Some(title) = self
            .state
            .page
            .as_ref()
            .map(|p| p.header.title().to_owned())
        else {
            return;
        };
        let (ids, _) = self.state.queue_from(0);
        if ids.is_empty() {
            return self.say("Nothing here can be streamed", cx);
        }
        self.enqueue(ids, &title, next, cx);
    }

    fn enqueue(&mut self, ids: Vec<String>, title: &str, next: bool, cx: &mut Context<Self>) {
        let count = ids.len();
        self.send(Request::Enqueue { ids, next });
        let what = if count > 1 {
            format!("{title} ({count} songs)")
        } else {
            title.to_owned()
        };
        self.say(
            if next {
                format!("Playing next: {what}")
            } else {
                format!("Added to the queue: {what}")
            },
            cx,
        );
    }

    /// A line over the player for a moment. A later one replaces it, and
    /// only the latest one's timer takes it away.
    pub(super) fn say(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        self.said += 1;
        let mine = self.said;
        self.saying = Some(text.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAID_FOR).await;
            let _ = this.update(cx, |this, cx| {
                if this.said == mine {
                    this.saying = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn row_menu_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.row_menu.as_ref()?;
        let item = |key: &'static str, label: &'static str, next: bool, cx: &mut Context<Self>| {
            let (id, title) = (menu.id.clone(), menu.title.clone());
            div()
                .id(key)
                .h(px(32.))
                .px_3()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_color(bright())
                .hover(|d| d.bg(surface()))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.row_menu = None;
                    this.enqueue(vec![id.clone()], &title, next, cx);
                }))
        };
        let list = div()
            .id("row-menu")
            .w(px(184.))
            .py_1()
            .flex()
            .flex_col()
            .bg(panel())
            .border_1()
            .border_color(rule())
            .child(item("menu-next", "Play Next", true, cx))
            .child(item("menu-later", "Add to Queue", false, cx))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.row_menu = None;
                cx.notify();
            }));
        Some(
            deferred(
                anchored()
                    .position(menu.at)
                    .snap_to_window_with_margin(px(8.))
                    .child(list),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    pub(super) fn saying_layer(&self) -> Option<AnyElement> {
        let text = self.saying.clone()?;
        Some(
            div()
                .absolute()
                .bottom(px(ABOVE_PLAYER))
                .left_0()
                .right_0()
                .flex()
                .justify_center()
                .child(
                    div()
                        .max_w(px(560.))
                        .px_4()
                        .py_2()
                        .bg(panel())
                        .border_1()
                        .border_color(rule())
                        .text_color(bright())
                        .one_line()
                        .child(text),
                )
                .into_any_element(),
        )
    }
}
