// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The library's pages: songs as a table, albums, artists and playlists as a
//! wall of covers, what was added lately grouped by when, an opened album with
//! its record at the top, and the queue.
//!
//! **Covers carry the page.** A table of a thousand titles is a spreadsheet;
//! the same table with each row's record beside it is a music library. Every
//! cover is asked for when its row is drawn — see `art.rs` — and a row draws a
//! flat block in its place until it lands.
//!
//! **Type does the hierarchy.** Each page opens with a small capitalised label
//! for where it lives, its name very large and tight, and a quiet line of what
//! it holds — the contrast between those sizes is what keeps a dense list from
//! reading as heavy.

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    ParentElement, Rgba, SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
    px, relative, uniform_list,
};
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{LibraryKind, PlayMode, Request, View as Section, WriteAction};

use super::Slipmat;
use super::parts::{OneLine, art_square, artist_link, label_button};
use super::queueing::ROW_GROUP;
use crate::art::{THUMB, TILE};
use crate::icons::{Icon, icon};
use crate::state::{Place, SECTIONS, clock};
use crate::theme::{accent, base, blend, bright, dim, muted, panel, rule, surface};

const ROW: f32 = 54.;
const THUMB_PX: f32 = 40.;
const GUTTER: f32 = 40.;
pub(super) const SIDEBAR: f32 = 232.;
const TILE_MIN: f32 = 168.;
const TILE_GAP: f32 = 24.;
/// Below a tile: its title, its second line, and the air between them.
const CAPTION: f32 = 60.;
/// How long one beat of the playing row's bars takes.
const BEAT: Duration = Duration::from_millis(900);

/// Column widths of a track table, shared with its header so the two line up.
const LEAD_W: f32 = 48.;
const TITLE_W: f32 = 0.42;
const ARTIST_W: f32 = 0.26;
const TIME_W: f32 = 64.;

/// How a table's first column leads: with the record, or with the track's
/// number on an album page, where every record would be the same one.
#[derive(Clone, Copy, PartialEq)]
enum Lead {
    Cover,
    Number,
}

impl Slipmat {
    /// A page's head: where it lives in small capitals, its name large, what
    /// it holds under that, and the page's own actions across from it.
    pub(super) fn heading(
        &self,
        eyebrow: &'static str,
        title: String,
        meta: String,
        actions: Option<AnyElement>,
    ) -> impl IntoElement {
        div()
            .flex_shrink_0()
            .px(px(GUTTER))
            .pt(px(34.))
            .pb(px(26.))
            .flex()
            .flex_wrap()
            .items_end()
            .justify_between()
            .gap_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .min_w_0()
                    .child(eyebrow_label(eyebrow))
                    .child(
                        div()
                            .text_size(px(46.))
                            .line_height(px(50.))
                            .font_weight(FontWeight::EXTRA_BOLD)
                            .one_line()
                            .child(title),
                    )
                    .child(div().text_color(muted()).child(meta)),
            )
            .children(actions)
    }

    pub(super) fn section_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.state.page.is_some() {
            return self.opened_page(window, cx);
        }
        let place = self.state.place;
        if place == Place::Recent {
            return self.recent_page(window, cx);
        }
        let (eyebrow, title, meta) = if place == Place::Catalog {
            let meta = if self.state.searching {
                "Searching…".to_string()
            } else if self.state.catalog_query.is_empty() {
                "Type in the search field — results appear as you type".to_string()
            } else {
                format!(
                    "{} results for “{}”",
                    self.state.found.len(),
                    self.state.catalog_query
                )
            };
            ("APPLE MUSIC", "Browse & search".to_string(), meta)
        } else {
            let name = SECTIONS
                .iter()
                .find(|(s, _)| Place::Section(*s) == place)
                .map_or("Library", |(_, n)| n);
            let count = self.state.total.max(self.state.rows.len());
            (
                "LIBRARY",
                name.to_string(),
                format!("{count} {}", name.to_lowercase()),
            )
        };
        let empty = match place {
            Place::Catalog if self.state.searching => Some("Searching Apple Music…"),
            Place::Catalog if self.state.catalog_query.is_empty() => {
                Some("Search Apple Music for songs, albums, artists and playlists.")
            }
            Place::Catalog => Some("Nothing on Apple Music matches."),
            _ if !self.state.filter.is_empty() => Some("Nothing in your library matches."),
            _ => None,
        };

        let list = self.state.list();
        let songs = !list.is_empty() && list.iter().all(|e| matches!(e, Entry::Song(_)));
        let body = if list.is_empty() {
            empty_note(empty.unwrap_or(""))
        } else if songs {
            self.song_table(Lead::Cover, window, cx)
        } else if place == Place::Catalog {
            self.entry_rows(cx)
        } else {
            self.cover_grid(window, cx)
        };
        let actions = match place {
            Place::Section(section) => Some(self.section_actions(section, songs, cx)),
            _ => None,
        };

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.heading(eyebrow, title, meta, actions))
            .child(body)
            .into_any_element()
    }

    /// Play and Shuffle for a list of songs, and the order for any section.
    fn section_actions(&self, section: Section, songs: bool, cx: &mut Context<Self>) -> AnyElement {
        let (by, _) = self.state.sort;
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2p5()
            .when(songs, |d| {
                d.child(label_button(
                    "play-section",
                    Some(Icon::Play),
                    "Play",
                    true,
                    cx,
                    |this, _| this.play_page(PlayMode::InOrder),
                ))
                .child(label_button(
                    "shuffle-section",
                    Some(Icon::Shuffle),
                    "Shuffle",
                    false,
                    cx,
                    |this, _| this.play_page(PlayMode::Shuffled),
                ))
            })
            .child(
                div()
                    .id("sort")
                    .h(px(38.))
                    .px_3p5()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_1()
                    .border_color(rule())
                    .text_color(muted())
                    .cursor_pointer()
                    .hover(|d| d.text_color(bright()).bg(surface()))
                    .child(format!("Sort: {}", by.label()))
                    .on_click(cx.listener(|this, _, _, cx| this.cycle_sort(cx))),
            )
            .when(section == Section::Playlists, |d| {
                d.child(
                    div()
                        .id("new-playlist")
                        .h(px(38.))
                        .px_3p5()
                        .flex()
                        .items_center()
                        .gap_2()
                        .bg(surface())
                        .text_color(bright())
                        .cursor_pointer()
                        .hover(|d| d.bg(rule()))
                        .child(icon(Icon::Add, 14., bright()))
                        .child("New Playlist")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.ask_playlist_name(Vec::new(), window, cx)
                        })),
                )
            })
            .into_any_element()
    }

    /// What "Add to Library" on this page would add: a catalog album or
    /// playlist itself, or for an artist their albums — Apple takes no artist
    /// into a library, and one is there once something of theirs is. `ids` is
    /// comma-separated; the daemon sends them one at a time.
    fn addable_to_library(&self, header: &Entry) -> Option<(LibraryKind, String, &'static str)> {
        match header {
            Entry::Album(a) if !a.library => {
                Some((LibraryKind::Albums, a.id.clone(), "Add to Library"))
            }
            Entry::Playlist(p) if !p.library => {
                Some((LibraryKind::Playlists, p.id.clone(), "Add to Library"))
            }
            Entry::Artist(ar) if !ar.library => {
                let albums: Vec<&str> = self
                    .state
                    .list()
                    .iter()
                    .filter_map(|e| match e {
                        Entry::Album(a) if !a.library => Some(a.id.as_str()),
                        _ => None,
                    })
                    .collect();
                (!albums.is_empty()).then(|| {
                    (
                        LibraryKind::Albums,
                        albums.join(","),
                        "Add Artist to Library",
                    )
                })
            }
            _ => None,
        }
    }

    /// An album, playlist or artist: its record and name at the top on a
    /// band tinted with the accent, the buttons that play it, and what is on
    /// it below.
    fn opened_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(page) = self.state.page.as_ref() else {
            return empty_note("");
        };
        let header = page.header.clone();
        // Where Back goes, by name when it is another page.
        let back_to = match self.state.behind.last() {
            Some(previous) => format!("‹  {}", previous.header.title()),
            None => "‹  Back".to_string(),
        };
        let songs = page
            .entries
            .iter()
            .filter(|e| matches!(e, Entry::Song(_)))
            .count();
        let albums_only = !page.entries.is_empty() && songs == 0;
        let (kind, year) = match &header {
            Entry::Album(a) => ("ALBUM", a.year.clone()),
            Entry::Playlist(_) => ("PLAYLIST", String::new()),
            Entry::Artist(_) => ("ARTIST", String::new()),
            Entry::Song(_) => ("SONG", String::new()),
        };
        let eyebrow = if year.is_empty() {
            kind.to_string()
        } else {
            format!("{kind} · {year}")
        };
        let meta = if let Some(why) = &self.state.page_error {
            why.clone()
        } else if self.state.opening {
            "Opening…".to_string()
        } else if albums_only {
            format!("{} albums", page.entries.len())
        } else {
            let minutes: u64 = page
                .entries
                .iter()
                .filter_map(|e| match e {
                    Entry::Song(t) => Some(t.duration_ms),
                    _ => None,
                })
                .sum::<u64>()
                / 60_000;
            format!("{songs} songs · {minutes} min")
        };
        let byline = match &header {
            Entry::Album(a) => a.artist.clone(),
            other => other.subtitle(),
        };
        let cover_path = self.art.path(header.artwork(), TILE);
        let can_play = songs > 0;
        let addable = self.addable_to_library(&header);
        let removable = match &header {
            Entry::Album(a) if a.library => Some(a.id.clone()),
            _ => None,
        };
        let confirming = removable.is_some() && self.confirm_remove == removable;
        // Only a playlist the user made takes songs.
        let editable = match &header {
            Entry::Playlist(p) if p.can_edit => Some(slipmat_core::ipc::PlaylistChoice {
                id: p.id.clone(),
                name: p.name.clone(),
            }),
            _ => None,
        };

        let top = div()
            .flex_shrink_0()
            .px(px(GUTTER))
            .pt_6()
            .pb_7()
            .flex()
            .flex_col()
            .gap_5()
            .bg(blend(panel(), accent(), 0.10))
            .border_b_1()
            .border_color(rule())
            .child(
                div()
                    .id("back")
                    .text_color(muted())
                    .text_size(px(12.5))
                    .cursor_pointer()
                    .hover(|d| d.text_color(bright()))
                    .one_line()
                    .child(back_to)
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap_8()
                    .child(art_square(cover_path, 220.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(260.))
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(eyebrow_label_owned(eyebrow))
                            .child(
                                div()
                                    .text_size(px(56.))
                                    .line_height(px(60.))
                                    .font_weight(FontWeight::EXTRA_BOLD)
                                    .line_clamp(2)
                                    .text_ellipsis()
                                    .child(header.title().to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex()
                                    .child(if matches!(header, Entry::Album(_)) {
                                        artist_link("page-artist", byline, cx).into_any_element()
                                    } else {
                                        div().one_line().child(byline).into_any_element()
                                    }),
                            )
                            .child(div().text_color(muted()).child(meta))
                            .when(can_play, |d| {
                                d.child(
                                    div()
                                        .pt_3()
                                        .flex()
                                        .flex_wrap()
                                        .gap_2p5()
                                        .child(label_button(
                                            "play-all",
                                            Some(Icon::Play),
                                            "Play",
                                            true,
                                            cx,
                                            |this, _| this.play_page(PlayMode::InOrder),
                                        ))
                                        .child(label_button(
                                            "shuffle-all",
                                            Some(Icon::Shuffle),
                                            "Shuffle",
                                            false,
                                            cx,
                                            |this, _| this.play_page(PlayMode::Shuffled),
                                        ))
                                        .child(label_button(
                                            "next-all",
                                            Some(Icon::PlayNext),
                                            "Play Next",
                                            false,
                                            cx,
                                            |this, cx| this.enqueue_page(true, cx),
                                        ))
                                        .child(label_button(
                                            "queue-all",
                                            Some(Icon::Queue),
                                            "Add to Queue",
                                            false,
                                            cx,
                                            |this, cx| this.enqueue_page(false, cx),
                                        )),
                                )
                            })
                            .when_some(addable, |d, (kind, ids, label)| {
                                d.child(div().pt_2().flex().child(label_button(
                                    "page-add-library",
                                    Some(Icon::Add),
                                    label,
                                    false,
                                    cx,
                                    move |this, _| {
                                        this.send(Request::Write {
                                            action: WriteAction::AddToLibrary,
                                            id: ids.clone(),
                                            kind,
                                        })
                                    },
                                )))
                            })
                            .when_some(removable, |d, id| {
                                d.child(div().pt_2().flex().child(label_button(
                                    "page-remove-library",
                                    None,
                                    if confirming {
                                        "Click again to remove"
                                    } else {
                                        "Remove from Library"
                                    },
                                    confirming,
                                    cx,
                                    move |this, cx| this.remove_album(&id, cx),
                                )))
                            })
                            .when_some(editable, |d, to| {
                                d.child(div().pt_2().flex().child(label_button(
                                    "add-songs",
                                    Some(Icon::Add),
                                    "Add Songs",
                                    false,
                                    cx,
                                    move |this, cx| this.start_adding(to.clone(), cx),
                                )))
                            }),
                    ),
            );

        let lead = if matches!(header, Entry::Album(_)) {
            Lead::Number
        } else {
            Lead::Cover
        };
        let body = if self.state.opening && self.state.list().is_empty() {
            empty_note("")
        } else if albums_only {
            self.cover_grid(window, cx)
        } else {
            self.song_table(lead, window, cx)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(top)
            .child(body)
            .into_any_element()
    }

    fn play_page(&mut self, start: PlayMode) {
        let (ids, _) = self.state.queue_from(0);
        if !ids.is_empty() {
            self.send(Request::Play {
                ids,
                index: 0,
                start,
            });
        }
    }

    fn song_table(
        &mut self,
        lead: Lead,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = self.state.list().len();
        // The bars dance only while someone could be watching them: a window
        // in the background would redraw sixty times a second for nobody.
        let lively = self.state.snap.playing && window.is_window_active();
        let rows = uniform_list(
            "songs",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                // A row just clicked is drawn as playing before the player
                // confirms it, with its bars still until it does.
                let starting = this.state.starting.clone();
                let playing = starting.clone().or(this.state.snap.track_id.clone());
                let lively = lively && starting.is_none();
                range
                    .filter_map(|ix| {
                        let Entry::Song(t) = this.state.list().get(ix)?.clone() else {
                            return None;
                        };
                        let is_playing =
                            playing.is_some() && t.catalog_id.as_deref() == playing.as_deref();
                        let first = match lead {
                            Lead::Cover => Leading::Cover(this.art.path(t.artwork.as_ref(), THUMB)),
                            Lead::Number => Leading::Number {
                                n: t.track_number as usize,
                                popular: t.popular,
                            },
                        };
                        let fields = [t.title, t.artist, t.album, clock(t.duration_ms)];
                        Some(
                            track_row(
                                ix,
                                first,
                                fields,
                                is_playing,
                                lively,
                                Some(this.queue_buttons(ix, cx)),
                                cx,
                            )
                            .group(ROW_GROUP)
                            .on_click(cx.listener(move |this, _, _, cx| this.activate(ix, cx)))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                    this.open_row_menu(ix, e.position, cx)
                                }),
                            )
                            .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .px(px(GUTTER));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(columns_header(lead == Lead::Number))
            .child(rows)
            .into_any_element()
    }

    /// How many tiles fit across, and how wide each is, for the content area.
    fn tiles_across(window: &Window) -> (usize, f32) {
        let width = f32::from(window.viewport_size().width) - SIDEBAR - GUTTER * 2.;
        let across = ((width + TILE_GAP) / (TILE_MIN + TILE_GAP)).floor().max(2.) as usize;
        let tile = ((width - TILE_GAP * (across as f32 - 1.)) / across as f32).max(TILE_MIN / 2.);
        (across, tile)
    }

    /// Albums, artists or playlists as a wall of records, as many across as
    /// fit at a readable size.
    fn cover_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (across, tile) = Self::tiles_across(window);
        let count = self.state.list().len();
        let lines = count.div_ceil(across);
        uniform_list(
            "grid",
            lines,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|line| {
                        let mut row = div()
                            .h(px(tile + CAPTION + TILE_GAP))
                            .flex()
                            .gap(px(TILE_GAP));
                        for ix in line * across..((line + 1) * across).min(count) {
                            let Some(entry) = this.state.list().get(ix).cloned() else {
                                continue;
                            };
                            let path = this.art.path(entry.artwork(), TILE);
                            row = row.child(cover_tile(ix, &entry, path, tile, None, cx));
                        }
                        row.into_any_element()
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .px(px(GUTTER))
        .into_any_element()
    }

    /// What was added lately, grouped by when: today, this week, this month,
    /// and before that.
    fn recent_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let (_, tile) = Self::tiles_across(window);
        let mut groups: Vec<(&'static str, Vec<(usize, Entry)>)> = vec![
            ("TODAY", Vec::new()),
            ("THIS WEEK", Vec::new()),
            ("THIS MONTH", Vec::new()),
            ("EARLIER", Vec::new()),
        ];
        for (ix, entry) in self.state.recent.iter().cloned().enumerate() {
            let age = entry.days_since_added();
            let group = match age {
                Some(a) if a <= 0 => 0,
                Some(a) if a < 7 => 1,
                Some(a) if a < 31 => 2,
                _ => 3,
            };
            groups[group].1.push((ix, entry));
        }

        let mut body = div()
            .id("recent")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(GUTTER))
            .pb_8()
            .child(div().pb_2().text_size(px(12.)).text_color(dim()).child(
                "Apple lists albums and playlists here; the songs you add arrive inside them.",
            ));
        for (label, items) in groups.into_iter().filter(|(_, items)| !items.is_empty()) {
            let mut grid = div().flex().flex_wrap().gap(px(TILE_GAP));
            for (ix, entry) in items.iter() {
                let path = self.art.path(entry.artwork(), TILE);
                let kind = match entry {
                    Entry::Playlist(_) => "PLAYLIST",
                    _ => "ALBUM",
                };
                grid = grid.child(cover_tile(*ix, entry, path, tile, Some(kind), cx));
            }
            body = body.child(
                div()
                    .pt_7()
                    .flex()
                    .flex_col()
                    .gap_3p5()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap_3()
                            .child(eyebrow_label(label))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(dim())
                                    .child(items.len().to_string()),
                            ),
                    )
                    .child(grid),
            );
        }
        let meta = if self.state.recent_loading {
            "Asking Apple…".to_string()
        } else {
            "Albums and playlists, newest first".to_string()
        };
        let empty = !self.state.recent_loading && self.state.recent.is_empty();
        let why = self
            .state
            .recent_error
            .clone()
            .unwrap_or_else(|| "Nothing added lately.".to_string());
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.heading("LIBRARY", "Recently Added".into(), meta, None))
            .when(empty, |d| {
                d.child(
                    div()
                        .px(px(GUTTER))
                        .pt_2()
                        .text_color(dim())
                        .text_size(px(15.))
                        .child(why),
                )
            })
            .when(!empty, |d| d.child(body))
            .into_any_element()
    }

    /// Mixed results — the catalog's songs, albums and artists together — as
    /// rows with a cover each and the kind spelled out.
    fn entry_rows(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.state.list().len();
        uniform_list(
            "results",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                range
                    .filter_map(|ix| {
                        let entry = this.state.list().get(ix)?.clone();
                        let path = this.art.path(entry.artwork(), THUMB);
                        let kind = match &entry {
                            Entry::Song(_) => "Song",
                            Entry::Album(_) => "Album",
                            Entry::Artist(_) => "Artist",
                            Entry::Playlist(_) => "Playlist",
                        };
                        Some(
                            div()
                                .id(("result", ix))
                                .w_full()
                                .h(px(ROW))
                                .px_2()
                                .flex()
                                .items_center()
                                .gap_3()
                                .cursor_pointer()
                                .hover(|d| d.bg(surface()))
                                .child(art_square(path, THUMB_PX))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .child(div().one_line().child(entry.title().to_string()))
                                        .child(
                                            div()
                                                .text_color(muted())
                                                .text_size(px(12.))
                                                .one_line()
                                                .child(entry.subtitle()),
                                        ),
                                )
                                .when(matches!(entry, Entry::Song(_)), |d| {
                                    d.group(ROW_GROUP).child(this.queue_buttons(ix, cx))
                                })
                                .child(
                                    div()
                                        .w(px(72.))
                                        .text_color(dim())
                                        .text_size(px(12.))
                                        .child(kind),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| this.activate(ix, cx)))
                                .when(matches!(entry, Entry::Song(_)), |d| {
                                    d.on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                                            this.open_row_menu(ix, e.position, cx)
                                        }),
                                    )
                                })
                                .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .px(px(GUTTER - 8.))
        .into_any_element()
    }

    pub(super) fn queue_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let count = self.state.queue.len();
        let lively = self.state.snap.playing && window.is_window_active();
        let rows = uniform_list(
            "queue",
            count,
            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                let position = this.state.position;
                range
                    .filter_map(|ix| {
                        let item = this.state.queue.get(ix)?;
                        let fields = [
                            item.title.clone(),
                            item.artist.clone(),
                            item.album.clone(),
                            clock(item.duration_ms),
                        ];
                        Some(
                            track_row(
                                ix,
                                Leading::Number {
                                    n: ix + 1,
                                    popular: false,
                                },
                                fields,
                                ix == position,
                                lively,
                                None,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, _| {
                                this.send(Request::JumpTo { index: ix })
                            }))
                            .into_any_element(),
                        )
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .flex_1()
        .px(px(GUTTER));
        let meta = format!("{count} {}", if count == 1 { "track" } else { "tracks" });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.heading("PLAYING", "Queue".into(), meta, None))
            .when(count > 0, |d| d.child(columns_header(true)))
            .when(count == 0, |d| d.child(empty_note("Nothing queued.")))
            .child(rows)
            .into_any_element()
    }
}

/// The small capitals that say where a page lives.
fn eyebrow_label(text: &'static str) -> impl IntoElement {
    eyebrow_label_owned(text.to_string())
}

fn eyebrow_label_owned(text: String) -> impl IntoElement {
    div()
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(dim())
        .child(text)
}

fn empty_note(text: &'static str) -> AnyElement {
    div()
        .px(px(GUTTER))
        .pt_2()
        .text_color(dim())
        .text_size(px(15.))
        .child(text)
        .into_any_element()
}

/// A cover with its name under it. Hovering it raises a play band from the
/// cover's foot; `kind`, when given, is set in a block at its corner.
fn cover_tile(
    ix: usize,
    entry: &Entry,
    path: Option<std::path::PathBuf>,
    tile: f32,
    kind: Option<&'static str>,
    cx: &mut Context<Slipmat>,
) -> impl IntoElement {
    let group: SharedString = format!("tile-{ix}").into();
    div()
        .id(("tile", ix))
        .group(group.clone())
        .w(px(tile))
        .flex()
        .flex_col()
        .gap_1()
        .cursor_pointer()
        .child(
            div()
                .relative()
                .size(px(tile))
                .overflow_hidden()
                .child(art_square(path, tile))
                .children(kind.map(|kind| {
                    div()
                        .absolute()
                        .top_2()
                        .left_2()
                        .px_1p5()
                        .py_0p5()
                        .bg(veil(0.82))
                        .text_size(px(10.))
                        .font_weight(FontWeight::BOLD)
                        .child(kind)
                }))
                .child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .h(px(48.))
                        .px_2p5()
                        .flex()
                        .items_center()
                        .justify_between()
                        .bg(veil(0.88))
                        .opacity(0.)
                        .group_hover(group, |s| s.opacity(1.))
                        .child(
                            div()
                                .size(px(32.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(accent())
                                .child(crate::icons::icon(Icon::Play, 10., base())),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Open"),
                        ),
                ),
        )
        .child(
            div()
                .pt_2()
                .font_weight(FontWeight::SEMIBOLD)
                .one_line()
                .child(entry.title().to_string()),
        )
        .child(
            div()
                .text_color(muted())
                .text_size(px(12.))
                .one_line()
                .child(entry.subtitle()),
        )
        .on_click(cx.listener(move |this, _, _, cx| this.activate(ix, cx)))
}

/// The ground at `alpha`, for a band laid over a picture.
fn veil(alpha: f32) -> Rgba {
    let mut c = base();
    c.a = alpha;
    c
}

fn columns_header(numbered: bool) -> impl IntoElement {
    let cell = |w: f32, text: &'static str| div().w(relative(w)).px_2().child(text);
    div()
        .flex_shrink_0()
        .mx(px(GUTTER))
        .h(px(30.))
        .flex()
        .items_center()
        .border_b_1()
        .border_color(rule())
        .text_size(px(11.))
        .font_weight(FontWeight::BOLD)
        .text_color(dim())
        .child(
            div()
                .w(px(LEAD_W))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .pr_3()
                .child(if numbered { "#" } else { "" }),
        )
        .child(cell(TITLE_W, "TITLE"))
        .child(cell(ARTIST_W, "ARTIST"))
        .child(div().flex_1().min_w_0().px_2().child("ALBUM"))
        .child(
            div()
                .w(px(TIME_W))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .px_2()
                .child("TIME"),
        )
}

/// What a table row starts with. A popular number carries the dot Apple
/// Music puts beside an album's most played songs.
enum Leading {
    Cover(Option<std::path::PathBuf>),
    Number { n: usize, popular: bool },
}

/// One row of a track table: its lead, title, artist, album and time. The
/// playing row's title is in the accent, with the bars beside it.
fn track_row(
    ix: usize,
    lead: Leading,
    fields: [String; 4],
    playing: bool,
    lively: bool,
    actions: Option<AnyElement>,
    cx: &mut Context<Slipmat>,
) -> Stateful<gpui::Div> {
    let [title, artist, album, time] = fields;
    let covered = matches!(lead, Leading::Cover(_));
    let popular = matches!(lead, Leading::Number { popular: true, .. });
    let first = match lead {
        Leading::Cover(path) => art_square(path, THUMB_PX),
        Leading::Number { .. } if playing => bars(lively).into_any_element(),
        Leading::Number { n, .. } => div()
            .text_color(dim())
            .child(n.to_string())
            .into_any_element(),
    };
    div()
        .id(("row", ix))
        .w_full()
        .h(px(ROW))
        .flex()
        .items_center()
        .cursor_pointer()
        .hover(|d| d.bg(surface()))
        .child(
            div()
                .w(px(LEAD_W))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_end()
                .gap_2()
                .pr(px(if covered { 0. } else { 12. }))
                .when(popular, |d| {
                    d.child(div().size(px(5.)).rounded_full().bg(muted()))
                })
                .child(first),
        )
        .child(
            div()
                .w(relative(TITLE_W))
                .min_w_0()
                .pl(px(14.))
                .pr_2()
                .flex()
                .items_center()
                .gap_2p5()
                .when(playing && covered, |d| d.child(bars(lively)))
                .child(
                    div()
                        .min_w_0()
                        .one_line()
                        .text_size(px(14.))
                        .text_color(if playing { accent() } else { bright() })
                        .font_weight(if playing {
                            FontWeight::BOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(title),
                ),
        )
        .child(
            div()
                .w(relative(ARTIST_W))
                .min_w_0()
                .px_2()
                .flex()
                .text_color(muted())
                .child(artist_link(("row-artist", ix), artist, cx)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .one_line()
                .text_color(dim())
                .child(album),
        )
        .children(actions)
        .child(
            div()
                .w(px(TIME_W))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .px_2()
                .text_color(dim())
                .child(time),
        )
}

/// The three bars by the playing track. They rise and fall while the music
/// plays and the window is in front, otherwise they stand still.
///
/// **Stepped, not animated.** A gpui animation redraws the whole window every
/// frame for as long as it runs, and these run for as long as music plays: in
/// a debug build that was a tenth of a core and every page transition stuttered
/// behind it. So the heights come from the clock, and the window's own ticker
/// redraws a few times a second while a list could be showing them — the bars
/// still move, at a fraction of the cost.
fn bars(lively: bool) -> impl IntoElement {
    let beat = lively.then(beat_phase);
    let bar = |phase: f32, rest: f32| {
        let height = match beat {
            Some(t) => {
                let x = (t + phase).fract();
                4. + 8. * (1. - (2. * x - 1.).abs())
            }
            None => 12. * rest,
        };
        div().w(px(3.)).h(px(height)).bg(accent())
    };
    div()
        .h(px(12.))
        .flex()
        .items_end()
        .gap(px(2.))
        .child(bar(0., 1.))
        .child(bar(0.33, 0.6))
        .child(bar(0.66, 0.85))
}

/// Where in a beat the bars are, from a clock shared by every row.
fn beat_phase() -> f32 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    (start.elapsed().as_secs_f32() / BEAT.as_secs_f32()).fract()
}
