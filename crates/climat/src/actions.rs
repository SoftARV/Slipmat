// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! `m`: what can be done with the selected row and the page it is on — the
//! terminal's right-click menu, offering what the window's does.
//!
//! Queueing, playlists and the library, for a song; adding or removing a
//! whole album, artist or playlist, for the page or a tile. Every item is one
//! request: the daemon says when Apple accepted, and the refresh it starts is
//! what brings the lists up to date, so nothing here edits a row.
//!
//! A new playlist needs a name, so the menu can turn into a one-line box that
//! owns the keyboard the way the filter does. Removing an album takes its
//! songs with it, so that item asks for a second `↵`.

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{LibraryKind, PlaylistChoice, Request, WriteAction};

use crate::theme::{accent, bright, dim, muted, panel};

#[derive(Default)]
pub struct Actions {
    pub menu: Option<Menu>,
    pub naming: Option<Naming>,
    /// The user's own playlists, newest change first, as the daemon last said.
    pub playlists: Vec<PlaylistChoice>,
}

pub struct Menu {
    title: String,
    items: Vec<Item>,
    cursor: usize,
    /// The item pressed once that wants a second press.
    armed: Option<usize>,
}

pub struct Naming {
    text: String,
    ids: Vec<String>,
}

struct Item {
    label: String,
    act: Act,
}

#[derive(Clone)]
enum Act {
    Enqueue {
        ids: Vec<String>,
        next: bool,
    },
    Write {
        action: WriteAction,
        kind: LibraryKind,
        id: String,
    },
    /// Turn the menu into the list of playlists these could go into.
    Pick {
        ids: Vec<String>,
    },
    AddTo {
        to: PlaylistChoice,
        ids: Vec<String>,
    },
    NewPlaylist {
        ids: Vec<String>,
    },
    /// Only on the second press.
    Twice(Box<Act>),
}

/// What a key in the menu or the name box came to.
pub enum Outcome {
    /// Still open, nothing sent.
    Stay,
    Closed,
    Send(Request, String),
}

/// What the menu is about: the row under the cursor, and the page around it.
pub struct Context<'a> {
    pub selected: Option<&'a Entry>,
    /// The album, artist or playlist whose page is showing.
    pub page: Option<&'a Entry>,
    /// Everything on screen, for a page's songs and an artist's albums.
    pub rows: &'a [Entry],
}

impl Actions {
    pub fn is_open(&self) -> bool {
        self.menu.is_some() || self.naming.is_some()
    }

    /// Open the menu, or say why there is nothing to offer.
    pub fn open(&mut self, cx: &Context) -> Result<(), &'static str> {
        let menu = menu_for(cx);
        if menu.items.is_empty() {
            return Err("Nothing to do with this one");
        }
        self.menu = Some(menu);
        Ok(())
    }

    pub fn key(&mut self, code: KeyCode) -> Outcome {
        if let Some(naming) = &mut self.naming {
            return match code {
                KeyCode::Char(c) => {
                    naming.text.push(c);
                    Outcome::Stay
                }
                KeyCode::Backspace => {
                    naming.text.pop();
                    Outcome::Stay
                }
                KeyCode::Esc => {
                    self.naming = None;
                    Outcome::Closed
                }
                KeyCode::Enter => {
                    let name = naming.text.trim().to_owned();
                    if name.is_empty() {
                        return Outcome::Stay;
                    }
                    let ids = std::mem::take(&mut naming.ids);
                    self.naming = None;
                    Outcome::Send(
                        Request::CreatePlaylist {
                            name: name.clone(),
                            ids,
                        },
                        format!("Creating “{name}”…"),
                    )
                }
                _ => Outcome::Stay,
            };
        }
        let Some(menu) = &mut self.menu else {
            return Outcome::Closed;
        };
        match code {
            KeyCode::Up => {
                menu.cursor = menu.cursor.saturating_sub(1);
                menu.armed = None;
                Outcome::Stay
            }
            KeyCode::Down => {
                menu.cursor = (menu.cursor + 1).min(menu.items.len().saturating_sub(1));
                menu.armed = None;
                Outcome::Stay
            }
            KeyCode::Esc | KeyCode::Char('m') => {
                self.menu = None;
                Outcome::Closed
            }
            KeyCode::Enter => {
                let at = menu.cursor;
                let Some(act) = menu.items.get(at).map(|i| i.act.clone()) else {
                    return Outcome::Stay;
                };
                if let Act::Twice(act) = act {
                    if menu.armed != Some(at) {
                        menu.armed = Some(at);
                        return Outcome::Stay;
                    }
                    return self.run(*act);
                }
                self.run(act)
            }
            _ => Outcome::Stay,
        }
    }

    fn run(&mut self, act: Act) -> Outcome {
        self.menu = None;
        match act {
            Act::Enqueue { ids, next } => {
                let said = match (next, ids.len()) {
                    (true, 1) => "Playing next".to_owned(),
                    (false, 1) => "Added to the queue".to_owned(),
                    (true, n) => format!("Playing {n} songs next"),
                    (false, n) => format!("Added {n} songs to the queue"),
                };
                Outcome::Send(Request::Enqueue { ids, next }, said)
            }
            Act::Write { action, kind, id } => {
                let said = match action {
                    WriteAction::RemoveFromLibrary => "Removing from your library…",
                    _ => "Sending to your library…",
                };
                Outcome::Send(Request::Write { action, id, kind }, said.to_owned())
            }
            Act::Pick { ids } => {
                let mut items: Vec<Item> = self
                    .playlists
                    .iter()
                    .map(|to| Item {
                        label: to.name.clone(),
                        act: Act::AddTo {
                            to: to.clone(),
                            ids: ids.clone(),
                        },
                    })
                    .collect();
                items.insert(
                    0,
                    Item {
                        label: "New Playlist…".into(),
                        act: Act::NewPlaylist { ids },
                    },
                );
                self.menu = Some(Menu {
                    title: "Add to Playlist".into(),
                    items,
                    cursor: 0,
                    armed: None,
                });
                Outcome::Stay
            }
            Act::AddTo { to, ids } => {
                let said = format!("Adding to “{}”…", to.name);
                Outcome::Send(
                    Request::AddToPlaylist {
                        playlist: to.id,
                        name: to.name,
                        ids,
                    },
                    said,
                )
            }
            Act::NewPlaylist { ids } => {
                self.naming = Some(Naming {
                    text: String::new(),
                    ids,
                });
                Outcome::Stay
            }
            Act::Twice(act) => self.run(*act),
        }
    }
}

fn menu_for(cx: &Context) -> Menu {
    let mut items = Vec::new();
    let mut title = String::new();
    match cx.selected {
        Some(Entry::Song(track)) => {
            title = track.title.clone();
            if let Some(id) = &track.catalog_id {
                let ids = vec![id.clone()];
                items.push(item(
                    "Play Next",
                    Act::Enqueue {
                        ids: ids.clone(),
                        next: true,
                    },
                ));
                items.push(item(
                    "Add to Queue",
                    Act::Enqueue {
                        ids: ids.clone(),
                        next: false,
                    },
                ));
                items.push(item("Add to Playlist…", Act::Pick { ids: ids.clone() }));
                if let Some(library_id) = &track.library_id {
                    items.push(item(
                        "Remove from Library",
                        write(
                            WriteAction::RemoveFromLibrary,
                            LibraryKind::Songs,
                            library_id,
                        ),
                    ));
                } else if !track.in_library {
                    items.push(item(
                        "Add to Library",
                        write(WriteAction::AddToLibrary, LibraryKind::Songs, id),
                    ));
                }
            }
        }
        Some(other) => {
            title = other.title().to_owned();
            items.extend(whole(other, &[], ""));
        }
        None => {}
    }
    if let Some(page) = cx.page {
        if title.is_empty() {
            title = page.title().to_owned();
        }
        let songs: Vec<String> = cx
            .rows
            .iter()
            .filter_map(|e| e.catalog_id().map(str::to_owned))
            .collect();
        if !songs.is_empty() {
            let n = songs.len();
            items.push(item(
                &format!("Add All {n} to Playlist…"),
                Act::Pick { ids: songs },
            ));
        }
        items.extend(whole(page, cx.rows, " (this page)"));
    }
    Menu {
        title,
        items,
        cursor: 0,
        armed: None,
    }
}

/// Adding or removing a whole album, playlist or artist.
fn whole(entry: &Entry, rows: &[Entry], whose: &str) -> Vec<Item> {
    match entry {
        Entry::Album(a) if a.library => vec![item(
            &format!("Remove Album from Library{whose}"),
            Act::Twice(Box::new(write(
                WriteAction::RemoveFromLibrary,
                LibraryKind::Albums,
                &a.id,
            ))),
        )],
        Entry::Album(a) => vec![item(
            &format!("Add Album to Library{whose}"),
            write(WriteAction::AddToLibrary, LibraryKind::Albums, &a.id),
        )],
        Entry::Playlist(p) if !p.library => vec![item(
            &format!("Add Playlist to Library{whose}"),
            write(WriteAction::AddToLibrary, LibraryKind::Playlists, &p.id),
        )],
        // Apple takes no artist into a library; one is there once something
        // of theirs is, so it is their albums on the page that go.
        Entry::Artist(ar) if !ar.library => {
            let albums: Vec<&str> = rows
                .iter()
                .filter_map(|e| match e {
                    Entry::Album(a) if !a.library => Some(a.id.as_str()),
                    _ => None,
                })
                .collect();
            if albums.is_empty() {
                return Vec::new();
            }
            vec![item(
                &format!("Add Artist to Library{whose}"),
                write(
                    WriteAction::AddToLibrary,
                    LibraryKind::Albums,
                    &albums.join(","),
                ),
            )]
        }
        _ => Vec::new(),
    }
}

fn item(label: &str, act: Act) -> Item {
    Item {
        label: label.to_owned(),
        act,
    }
}

fn write(action: WriteAction, kind: LibraryKind, id: &str) -> Act {
    Act::Write {
        action,
        kind,
        id: id.to_owned(),
    }
}

/// The menu or the name box, over the middle of `area`.
pub fn draw(frame: &mut Frame, area: Rect, actions: &Actions) {
    if let Some(naming) = &actions.naming {
        let songs = match naming.ids.len() {
            0 => "Empty to start with".to_owned(),
            1 => "With the song you chose".to_owned(),
            n => format!("With the {n} songs you chose"),
        };
        let lines = vec![
            Line::from(Span::styled(songs, Style::from(dim()))),
            Line::default(),
            Line::from(vec![
                Span::styled(naming.text.clone(), Style::from(bright())),
                Span::styled("▏", Style::from(accent())),
            ]),
            Line::default(),
            Line::from(Span::styled("↵ create · esc cancel", Style::from(muted()))),
        ];
        popup(frame, area, "New Playlist", lines, 44);
        return;
    }
    let Some(menu) = &actions.menu else {
        return;
    };
    let mut lines = Vec::new();
    for (i, it) in menu.items.iter().enumerate() {
        let here = i == menu.cursor;
        let label = if menu.armed == Some(i) {
            "Press ↵ again to remove · its songs go too".to_owned()
        } else {
            it.label.clone()
        };
        let style = match (here, menu.armed == Some(i)) {
            (_, true) => Style::from(accent()).add_modifier(Modifier::BOLD),
            (true, _) => Style::from(bright()).add_modifier(Modifier::BOLD),
            _ => Style::from(muted()),
        };
        lines.push(Line::from(vec![
            Span::styled(if here { "▌ " } else { "  " }, Style::from(accent())),
            Span::styled(label, style),
        ]));
    }
    lines.push(Line::default());
    lines.push(Line::from(Span::styled(
        "↑↓ move · ↵ choose · esc close",
        Style::from(dim()),
    )));
    popup(frame, area, &menu.title, lines, 52);
}

fn popup(frame: &mut Frame, area: Rect, title: &str, lines: Vec<Line>, width: u16) {
    let width = width.min(area.width);
    let height = (lines.len() as u16 + 2).min(area.height);
    let at = Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    };
    let title: String = title
        .chars()
        .take(width.saturating_sub(4) as usize)
        .collect();
    frame.render_widget(Clear, at);
    frame.render_widget(
        Paragraph::new(lines).block(
            Block::new()
                .borders(Borders::ALL)
                .border_style(Style::from(dim()))
                .title(Span::styled(
                    format!(" {title} "),
                    Style::from(bright()).add_modifier(Modifier::BOLD),
                ))
                .style(Style::new().bg(panel())),
        ),
        at,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipmat_core::music::types::{Album, Track, TrackId};

    fn song(library_id: Option<&str>) -> Entry {
        Entry::Song(Track {
            date_added: String::new(),
            year: String::new(),
            favorite: false,
            in_library: library_id.is_some(),
            popular: false,
            library_id: library_id.map(Into::into),
            id: TrackId("l.1".into()),
            catalog_id: Some("1".into()),
            title: "KICK BACK".into(),
            artist: String::new(),
            album: String::new(),
            duration_ms: 0,
            track_number: 1,
            artwork: None,
        })
    }

    fn labels(actions: &Actions) -> Vec<String> {
        let menu = actions.menu.as_ref().expect("open");
        menu.items.iter().map(|i| i.label.clone()).collect()
    }

    #[test]
    fn a_song_offers_queueing_playlists_and_the_library() {
        let mut a = Actions::default();
        let s = song(None);
        a.open(&Context {
            selected: Some(&s),
            page: None,
            rows: &[],
        })
        .expect("menu");
        assert_eq!(
            labels(&a),
            [
                "Play Next",
                "Add to Queue",
                "Add to Playlist…",
                "Add to Library"
            ]
        );
        let s = song(Some("i.abc"));
        a.open(&Context {
            selected: Some(&s),
            page: None,
            rows: &[],
        })
        .expect("menu");
        assert!(labels(&a).contains(&"Remove from Library".to_owned()));
    }

    #[test]
    fn removing_an_album_takes_two_presses() {
        let album = Entry::Album(Album {
            id: "l.1".into(),
            date_added: String::new(),
            name: "KICK BACK".into(),
            artist: String::new(),
            artwork: None,
            year: String::new(),
            track_count: 1,
            library: true,
        });
        let mut a = Actions::default();
        a.open(&Context {
            selected: Some(&album),
            page: None,
            rows: &[],
        })
        .expect("menu");
        assert!(matches!(a.key(KeyCode::Enter), Outcome::Stay));
        match a.key(KeyCode::Enter) {
            Outcome::Send(Request::Write { action, kind, id }, _) => {
                assert_eq!(action, WriteAction::RemoveFromLibrary);
                assert_eq!(kind, LibraryKind::Albums);
                assert_eq!(id, "l.1");
            }
            _ => panic!("the second press removes"),
        }
    }

    #[test]
    fn a_new_playlist_is_named_then_created_with_the_song() {
        let mut a = Actions::default();
        let s = song(None);
        a.open(&Context {
            selected: Some(&s),
            page: None,
            rows: &[],
        })
        .expect("menu");
        a.key(KeyCode::Down);
        a.key(KeyCode::Down);
        a.key(KeyCode::Enter); // Add to Playlist…
        a.key(KeyCode::Enter); // New Playlist…
        for c in "Mix".chars() {
            a.key(KeyCode::Char(c));
        }
        match a.key(KeyCode::Enter) {
            Outcome::Send(Request::CreatePlaylist { name, ids }, _) => {
                assert_eq!(name, "Mix");
                assert_eq!(ids, ["1"]);
            }
            _ => panic!("enter creates"),
        }
        assert!(!a.is_open());
    }
}
