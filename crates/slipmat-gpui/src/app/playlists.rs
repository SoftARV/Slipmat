// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Making playlists and filling them, from either end.
//!
//! From a song, its menu offers the user's own playlists and a new one. From
//! a playlist, "Add Songs" turns every song row into a one-click add until
//! "Done" — browse or search as usual, and the playlist stays the target.
//!
//! Apple answers a write before a re-read shows it, so nothing here edits a
//! list on screen: the daemon says when Apple accepted, and the refresh it
//! starts brings the playlist up to date.

use gpui::Focusable;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use slipmat_core::ipc::{PlaylistChoice, Request};

use super::Slipmat;
use super::parts::OneLine;
use crate::theme::{accent, base, bright, dim, muted, panel, rule, surface};

/// A new playlist waiting for its name, and the songs it will start with.
pub(super) struct Naming {
    ids: Vec<String>,
}

impl Slipmat {
    /// Ask for a name, then make a playlist holding `ids` (which may be none).
    pub(super) fn ask_playlist_name(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.naming = Some(Naming { ids });
        self.playlist_name.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.playlist_name.focus_handle(cx));
        cx.notify();
    }

    pub(super) fn create_named(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.playlist_name.read(cx).text().trim().to_owned();
        if name.is_empty() {
            return;
        }
        let Some(naming) = self.naming.take() else {
            return;
        };
        self.send(Request::CreatePlaylist {
            name,
            ids: naming.ids,
        });
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn cancel_naming(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.naming = None;
        window.focus(&self.focus);
        cx.notify();
    }

    pub(super) fn add_to_playlist(&mut self, to: &PlaylistChoice, ids: Vec<String>) {
        self.send(Request::AddToPlaylist {
            playlist: to.id.clone(),
            name: to.name.clone(),
            ids,
        });
    }

    /// The first press arms, the second removes: an album leaving the
    /// library takes its songs with it.
    pub(super) fn remove_album(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.confirm_remove.as_deref() == Some(id) {
            self.confirm_remove = None;
            self.send(Request::Write {
                action: slipmat_core::ipc::WriteAction::RemoveFromLibrary,
                id: id.to_owned(),
                kind: slipmat_core::ipc::LibraryKind::Albums,
            });
        } else {
            self.confirm_remove = Some(id.to_owned());
        }
        cx.notify();
    }

    /// Song rows add to `to` with one click until [`Slipmat::stop_adding`].
    pub(super) fn start_adding(&mut self, to: PlaylistChoice, cx: &mut Context<Self>) {
        self.adding_to = Some(to);
        cx.notify();
    }

    pub(super) fn stop_adding(&mut self, cx: &mut Context<Self>) {
        self.adding_to = None;
        cx.notify();
    }

    /// The new-playlist dialog, over everything, while a name is wanted.
    pub(super) fn naming_layer(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let naming = self.naming.as_ref()?;
        let songs = match naming.ids.len() {
            0 => "Empty to start with".to_owned(),
            1 => "With the song you chose".to_owned(),
            n => format!("With the {n} songs you chose"),
        };
        let button = |key: &'static str, label: &'static str, primary: bool| {
            div()
                .id(key)
                .h(px(34.))
                .px_4()
                .flex()
                .items_center()
                .cursor_pointer()
                .font_weight(FontWeight::SEMIBOLD)
                .when(primary, |d| d.bg(accent()).text_color(base()))
                .when(!primary, |d| d.bg(surface()).text_color(bright()))
                .child(label)
        };
        Some(
            div()
                .id("naming-veil")
                .occlude()
                .absolute()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::rgba(0x0000_0099))
                .on_click(cx.listener(|this, _, window, cx| this.cancel_naming(window, cx)))
                .child(
                    div()
                        .id("naming")
                        .w(px(380.))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .bg(panel())
                        .border_1()
                        .border_color(rule())
                        // A click inside is not a click on the veil.
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::BOLD)
                                .child("New Playlist"),
                        )
                        .child(div().text_color(dim()).child(songs))
                        .child(self.playlist_name.clone())
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(button("naming-cancel", "Cancel", false).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.cancel_naming(window, cx)
                                    }),
                                ))
                                .child(button("naming-create", "Create", true).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.create_named(window, cx)
                                    }),
                                )),
                        ),
                )
                .into_any_element(),
        )
    }

    /// The strip saying where song rows' "+" goes, with the way out of it.
    pub(super) fn adding_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let to = self.adding_to.as_ref()?;
        Some(
            div()
                .h(px(40.))
                .px_5()
                .flex()
                .items_center()
                .gap_3()
                .bg(panel())
                .border_b_1()
                .border_color(rule())
                .child(div().size(px(8.)).bg(accent()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .one_line()
                        .child(format!("Adding songs to “{}” — press + on a song", to.name)),
                )
                .child(
                    div()
                        .id("adding-done")
                        .h(px(28.))
                        .px_3()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .bg(surface())
                        .text_color(muted())
                        .hover(|d| d.text_color(bright()))
                        .child("Done")
                        .on_click(cx.listener(|this, _, _, cx| this.stop_adding(cx))),
                )
                .into_any_element(),
        )
    }
}
