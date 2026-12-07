// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Putting songs in the queue without playing them: the menu a right-click on
//! a song opens, the page's own button, and the line that says it happened.
//! The same menu also carries the song's library and playlist actions, which
//! are `playlists`' to carry out.
//!
//! **An insert, never a new queue.** Both go out as `Request::Enqueue`, which
//! the daemon turns into MusicKit's own `playNext` / `playLater`: rebuilding
//! the queue to add a song would restart the track and lose the gapless
//! buffer (rule 3).

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Context, InteractiveElement, IntoElement, ParentElement, Pixels, Point,
    StatefulInteractiveElement, Styled, Window, anchored, deferred, div, px,
};
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{Request, WriteAction};

use super::Slipmat;
use super::parts::{OneLine, Tip};
use crate::icons::{Icon, icon};
use crate::theme::{bright, dim, muted, panel, rule, surface};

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
    /// The song's `i.…` id, which removing it from the library needs.
    library_id: Option<String>,
    in_library: bool,
    /// Showing the playlists to add to, in place of the actions.
    picking: bool,
}

/// What a row menu item does once clicked.
#[derive(Clone)]
enum MenuAct {
    Enqueue { next: bool },
    Library(WriteAction),
    PickPlaylist(bool),
    NewPlaylist,
    AddTo(slipmat_core::ipc::PlaylistChoice),
}

impl Slipmat {
    /// Right-click on row `ix` of the list on screen.
    pub(super) fn open_row_menu(&mut self, ix: usize, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some((id, title)) = self.streamable(ix, cx) else {
            return;
        };
        let (library_id, in_library) = match self.state.list().get(ix) {
            Some(Entry::Song(t)) => (t.library_id.clone(), t.in_library),
            _ => (None, false),
        };
        self.row_menu = Some(RowMenu {
            at,
            id,
            title,
            library_id,
            in_library,
            picking: false,
        });
        cx.notify();
    }

    fn act(&mut self, act: MenuAct, window: &mut Window, cx: &mut Context<Self>) {
        let Some(menu) = self.row_menu.as_mut() else {
            return;
        };
        if let MenuAct::PickPlaylist(picking) = act {
            menu.picking = picking;
            return cx.notify();
        }
        let Some(menu) = self.row_menu.take() else {
            return;
        };
        match act {
            MenuAct::Enqueue { next } => self.enqueue(vec![menu.id], &menu.title, next, cx),
            MenuAct::Library(WriteAction::RemoveFromLibrary) => {
                if let Some(id) = menu.library_id {
                    self.send(Request::Write {
                        kind: Default::default(),
                        action: WriteAction::RemoveFromLibrary,
                        id,
                    });
                }
            }
            MenuAct::Library(action) => self.send(Request::Write {
                kind: Default::default(),
                action,
                id: menu.id,
            }),
            MenuAct::NewPlaylist => self.ask_playlist_name(vec![menu.id], window, cx),
            MenuAct::AddTo(to) => self.add_to_playlist(&to, vec![menu.id]),
            MenuAct::PickPlaylist(_) => {}
        }
        cx.notify();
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
            .when_some(self.adding_to.clone(), |d, to| {
                d.opacity(1.).child(
                    div()
                        .id(("row-add", ix))
                        .size(px(28.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .bg(surface())
                        .tooltip(move |_, cx| cx.new(|_| Tip("Add to the playlist")).into())
                        .child(icon(Icon::Add, 14., bright()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if let Some((id, _)) = this.streamable(ix, cx) {
                                this.add_to_playlist(&to, vec![id]);
                            }
                        })),
                )
            })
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
        let item = |key: String, label: String, act: MenuAct, cx: &mut Context<Self>| {
            div()
                .id(gpui::ElementId::Name(key.into()))
                .h(px(32.))
                .px_3()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_color(bright())
                .hover(|d| d.bg(surface()))
                .one_line()
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| this.act(act.clone(), window, cx)))
                .into_any_element()
        };
        let line = || div().my_1().h(px(1.)).bg(rule()).into_any_element();
        let mut items: Vec<AnyElement> = Vec::new();
        if menu.picking {
            items.push(item(
                "menu-back".into(),
                "‹ Back".into(),
                MenuAct::PickPlaylist(false),
                cx,
            ));
            items.push(line());
            items.push(item(
                "menu-new".into(),
                "New Playlist…".into(),
                MenuAct::NewPlaylist,
                cx,
            ));
            let mine = &self.state.playlists_to_add;
            if mine.is_empty() {
                items.push(
                    div()
                        .px_3()
                        .py_2()
                        .text_color(dim())
                        .child("No playlists of yours yet")
                        .into_any_element(),
                );
            }
            let choices: Vec<AnyElement> = mine
                .iter()
                .map(|p| {
                    item(
                        format!("menu-to-{}", p.id),
                        p.name.clone(),
                        MenuAct::AddTo(p.clone()),
                        cx,
                    )
                })
                .collect();
            items.push(
                div()
                    .id("menu-playlists")
                    .max_h(px(280.))
                    .overflow_y_scroll()
                    .children(choices)
                    .into_any_element(),
            );
        } else {
            items.push(item(
                "menu-next".into(),
                "Play Next".into(),
                MenuAct::Enqueue { next: true },
                cx,
            ));
            items.push(item(
                "menu-later".into(),
                "Add to Queue".into(),
                MenuAct::Enqueue { next: false },
                cx,
            ));
            items.push(line());
            items.push(item(
                "menu-playlist".into(),
                "Add to Playlist ›".into(),
                MenuAct::PickPlaylist(true),
                cx,
            ));
            if menu.library_id.is_some() {
                items.push(item(
                    "menu-remove".into(),
                    "Remove from Library".into(),
                    MenuAct::Library(WriteAction::RemoveFromLibrary),
                    cx,
                ));
            } else if !menu.in_library {
                items.push(item(
                    "menu-add".into(),
                    "Add to Library".into(),
                    MenuAct::Library(WriteAction::AddToLibrary),
                    cx,
                ));
            }
        }
        let list = div()
            .id("row-menu")
            // Drawn over the list, not beside it: without this a click on an
            // item also lands on the song row underneath and plays it.
            .occlude()
            .w(px(220.))
            .py_1()
            .flex()
            .flex_col()
            .bg(panel())
            .border_1()
            .border_color(rule())
            .children(items)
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
