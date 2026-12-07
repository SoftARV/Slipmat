// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! What the window knows, and how each daemon event changes it.
//!
//! Nothing in here draws. The daemon owns the queue and the library (rule 3):
//! every list is what the daemon last said, and a click sends a request and
//! waits for the echo rather than editing a list in place.

use slipmat_core::clock::Clock;
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{Account, Event, QueueItem, Snapshot, Stage, View as Section};
use slipmat_core::lyrics::Lyrics;

/// Where the main area is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Place {
    /// Albums and playlists added lately, from Apple's own list.
    Recent,
    Section(Section),
    /// All of Apple Music: empty until a search is submitted.
    Catalog,
    Queue,
    Lyrics,
    Account,
}

pub const SECTIONS: [(Section, &str); 4] = [
    (Section::Songs, "Songs"),
    (Section::Albums, "Albums"),
    (Section::Artists, "Artists"),
    (Section::Playlists, "Playlists"),
];

/// An album, artist or playlist opened from a section.
pub struct Page {
    /// The album, artist or playlist itself: its cover and its kind head the
    /// page.
    pub header: Entry,
    pub entries: Vec<Entry>,
}

/// How many pages back are remembered: far more than anyone steps through.
const PAGES_BEHIND: usize = 30;

pub struct State {
    pub stage: Stage,
    pub snap: Snapshot,
    pub clock: Clock,
    pub place: Place,
    /// The section's rows, as the daemon last sent them.
    pub rows: Vec<Entry>,
    pub total: usize,
    /// Each section's whole list as last sent, unfiltered: what a section
    /// shows the moment it is arrived at, while its fresh answer is on the
    /// way. A section that drew empty first and filled a beat later read as
    /// the window catching up with the click.
    pub known: Vec<(Section, Vec<Entry>, usize)>,
    /// A page opened over the section, until `back`.
    pub page: Option<Page>,
    /// The pages this one was opened from, the latest last: an artist
    /// reached from an album goes back to the album, not to the list under
    /// both.
    pub behind: Vec<Page>,
    pub opening: bool,
    /// Why the page being opened could not be.
    pub page_error: Option<String>,
    /// A page that answered while the old one was still leaving, kept for
    /// when the new one arrives; and whether what is on screen is only the
    /// name from the click, waiting for it.
    pub landed: Option<Page>,
    pub placeholder: bool,
    pub queue: Vec<QueueItem>,
    pub position: usize,
    /// What the library section is narrowed to, as typed.
    pub filter: String,
    /// The catalog search last submitted, its results, and whether Apple is
    /// still thinking about it.
    pub catalog_query: String,
    pub found: Vec<Entry>,
    pub searching: bool,
    pub lyrics_for: Option<String>,
    pub lyrics: Option<Lyrics>,
    /// Why the daemon cannot be talked to, once it cannot.
    pub lost: Option<String>,
    pub account: Option<Account>,
    /// Recently added albums and playlists, and whether Apple is still asked.
    pub recent: Vec<Entry>,
    pub recent_loading: bool,
    /// Why the list could not be had, when the daemon said so.
    pub recent_error: Option<String>,
    /// What the section on screen is ordered by, and whether reversed.
    pub sort: (slipmat_core::sort::SortBy, bool),
    /// Sign in was pressed and Apple's window has not been dealt with yet.
    pub signing_in: bool,
    /// FairPlay authentication state: the DRM backend needs a separate
    /// Apple ID login after the sidecar sign-in.
    pub fairplay_needed: bool,
    pub fairplay_authenticating: bool,
    pub fairplay_challenge: Option<String>,
    pub fairplay_error: Option<String>,
    /// Stars given or taken from this window, by catalog id. Apple answers a
    /// write with 202 and the library catches up later, so until it does the
    /// click is the better witness.
    pub starred: std::collections::HashMap<String, bool>,
    /// The song just clicked, until the player says it is the one playing:
    /// MusicKit takes most of a second to start, and a row that did nothing
    /// in that time was clicked again.
    pub starting: Option<String>,
    /// Where songs can be added: the user's own library playlists.
    pub playlists_to_add: Vec<slipmat_core::ipc::PlaylistChoice>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            stage: Stage::default(),
            snap: Snapshot::default(),
            clock: Clock::default(),
            place: Place::Section(Section::Songs),
            rows: Vec::new(),
            total: 0,
            known: Vec::new(),
            page: None,
            behind: Vec::new(),
            opening: false,
            page_error: None,
            landed: None,
            placeholder: false,
            queue: Vec::new(),
            position: 0,
            filter: String::new(),
            catalog_query: String::new(),
            found: Vec::new(),
            searching: false,
            lyrics_for: None,
            lyrics: None,
            lost: None,
            account: None,
            recent: Vec::new(),
            recent_loading: false,
            recent_error: None,
            sort: Default::default(),
            signing_in: false,
            fairplay_needed: false,
            fairplay_authenticating: false,
            fairplay_challenge: None,
            fairplay_error: None,
            starred: std::collections::HashMap::new(),
            starting: None,
            playlists_to_add: Vec::new(),
        }
    }
}

impl State {
    pub fn on_event(&mut self, event: Event) {
        match event {
            Event::Snapshot(snap) => {
                let now = self.clock.adopt(&snap);
                if snap.track_id.is_some() && snap.track_id == self.starting {
                    self.starting = None;
                }
                self.snap = snap;
                self.snap.position_ms = now;
            }
            Event::Account(account) => self.account = Some(account),
            Event::Recent { entries } => {
                self.recent = entries;
                self.recent_loading = false;
                self.recent_error = None;
            }
            // **A refusal ends the wait.** The daemon answers a request it
            // cannot read with an error, not with the event that was asked
            // for — and a page waiting only for that event waited for ever.
            // An older daemon than this window is the usual reason.
            Event::Error { detail } if self.opening => {
                self.opening = false;
                self.page_error = Some(detail);
            }
            Event::Error { detail } if self.recent_loading => {
                self.recent_loading = false;
                self.recent_error = Some(if detail.starts_with("unreadable request") {
                    "The running slipmatd is older than this window. Restart it to see Recently Added."
                        .to_string()
                } else {
                    detail
                });
            }
            Event::Stage(stage) => {
                if stage != Stage::SignedOut {
                    self.signing_in = false;
                }
                if stage == Stage::SignedOut {
                    self.rows.clear();
                    self.known.clear();
                    self.starred.clear();
                    self.queue.clear();
                    self.page = None;
                    self.behind.clear();
                }
                self.stage = stage;
            }
            Event::Queue { items, position } => {
                self.queue = items;
                self.position = position;
            }
            Event::Rows {
                view,
                entries,
                total,
            } => {
                // A slow answer for a section already left must not land on
                // screen; it is kept for the next visit. So is the answer for
                // the section being gone to, asked for as the click happened.
                let here = self.place == Place::Section(view);
                if !here || self.filter.is_empty() {
                    self.remember(view, &entries, total);
                }
                if here {
                    self.rows = entries;
                    self.total = total;
                }
            }
            Event::Results {
                query,
                entries,
                offset,
                ..
            } => {
                // A slow answer to a query since replaced must not land.
                if query == self.catalog_query {
                    if offset == 0 {
                        self.found = entries;
                    } else {
                        self.found.extend(entries);
                    }
                    self.searching = false;
                }
            }
            // Asked for as the click happened, so the answer can beat the
            // page it belongs to onto the screen: then it waits in `landed`.
            Event::Page {
                header, entries, ..
            } if self.opening => {
                self.opening = false;
                let page = Page { header, entries };
                if self.placeholder {
                    self.placeholder = false;
                    self.page = Some(page);
                } else {
                    self.landed = Some(page);
                }
            }
            Event::Lyrics { track_id, lyrics } => {
                self.lyrics_for = track_id;
                self.lyrics = lyrics;
            }
            Event::EditablePlaylists { playlists } => self.playlists_to_add = playlists,
            Event::FairPlayAuthNeeded => {
                self.fairplay_needed = true;
            }
            Event::FairPlayChallenge { prompt } => {
                self.fairplay_challenge = Some(prompt);
            }
            Event::FairPlayAuthResult { success, detail } => {
                self.fairplay_authenticating = false;
                self.fairplay_challenge = None;
                if success {
                    self.fairplay_needed = false;
                    self.fairplay_error = None;
                } else {
                    self.fairplay_error = Some(detail);
                }
            }
            _ => {}
        }
    }

    /// What of the snapshot is drawn, so a report that changes none of it can
    /// skip the frame. The position counts by the second, as the clock shows.
    pub fn on_screen(&self) -> impl PartialEq + use<> {
        let s = &self.snap;
        (
            s.track_id.clone(),
            s.title.clone(),
            s.artist.clone(),
            s.art_path.clone(),
            s.playing,
            s.busy,
            (s.shuffle, s.repeat, s.autoplay),
            (s.volume * 100.).round() as i64,
            s.duration_ms / 1_000,
            s.position_ms / 1_000,
            s.quality_kbps,
        )
    }

    /// Carry the position forward to now, never past the end of the track.
    pub fn advance(&mut self) {
        let now = self.clock.now();
        self.snap.position_ms = match self.snap.duration_ms {
            0 => now,
            length => now.min(length),
        };
    }

    /// The list on screen: an opened page's, else the catalog's results or
    /// the section's rows.
    fn remember(&mut self, view: Section, entries: &[Entry], total: usize) {
        self.known.retain(|(v, ..)| *v != view);
        self.known.push((view, entries.to_vec(), total));
    }

    /// What a section last held, to draw at once on arriving there.
    pub fn known(&self, view: Section) -> Option<(Vec<Entry>, usize)> {
        self.known
            .iter()
            .find(|(v, ..)| *v == view)
            .map(|(_, entries, total)| (entries.clone(), *total))
    }

    /// A page was asked for: whatever answers next is its answer.
    pub fn begin_opening(&mut self) {
        self.opening = true;
        self.page_error = None;
        self.landed = None;
    }

    /// The page asked for arrives on screen: the answer if it is in, else
    /// the clicked row's name until it is.
    pub fn show_page(&mut self, clicked: Entry) {
        // The page on screen is kept to come back to — unless it never
        // arrived, which leaves nothing worth returning to.
        if let Some(current) = self.page.take().filter(|_| !self.placeholder) {
            self.behind.push(current);
            if self.behind.len() > PAGES_BEHIND {
                self.behind.remove(0);
            }
        }
        match self.landed.take() {
            Some(page) => {
                self.placeholder = false;
                self.page = Some(page);
            }
            None => {
                self.placeholder = true;
                self.page = Some(Page {
                    header: clicked,
                    entries: Vec::new(),
                });
            }
        }
    }

    /// Back one page, or off the pages altogether when this was the first.
    pub fn page_back(&mut self) {
        match self.behind.pop() {
            Some(previous) => {
                self.page = Some(previous);
                self.opening = false;
                self.landed = None;
                self.placeholder = false;
                self.page_error = None;
            }
            None => self.close_page(),
        }
    }

    pub fn close_page(&mut self) {
        self.page = None;
        self.behind.clear();
        self.opening = false;
        self.landed = None;
        self.placeholder = false;
        self.page_error = None;
    }

    pub fn list(&self) -> &[Entry] {
        match (&self.page, self.place) {
            (Some(page), _) => &page.entries,
            (None, Place::Catalog) => &self.found,
            (None, Place::Recent) => &self.recent,
            _ => &self.rows,
        }
    }

    /// Which lyrics are held and how many lines: the list drawing them has to
    /// be told when either changes. **Not the track alone** — the daemon says
    /// "looking" for a track and then sends its lines under the same id, and
    /// a list reset only on a new id stayed at zero lines and drew nothing.
    pub fn lyrics_shape(&self) -> (Option<String>, usize) {
        (
            self.lyrics_for.clone(),
            self.lyrics.as_ref().map_or(0, |l| l.lines.len()),
        )
    }

    /// The lyrics, if they are for what is playing now.
    pub fn current_lyrics(&self) -> Option<&Lyrics> {
        let same = self.lyrics_for.is_some() && self.lyrics_for == self.snap.track_id;
        self.lyrics.as_ref().filter(|_| same)
    }

    /// The queue that clicking row `index` of the visible list starts: the
    /// whole list from there, skipping anything that cannot be streamed.
    pub fn queue_from(&self, index: usize) -> (Vec<String>, usize) {
        let list = self.list();
        let ids = list
            .iter()
            .filter_map(|e| e.catalog_id().map(str::to_owned))
            .collect();
        let at = list
            .iter()
            .take(index)
            .filter(|e| e.catalog_id().is_some())
            .count();
        (ids, at)
    }

    /// Whether the song playing is a favourite: a star from this window if
    /// there was one, else whatever the lists on hand say about it.
    pub fn playing_is_favorite(&self) -> bool {
        let Some(id) = self.snap.track_id.as_deref() else {
            return false;
        };
        if let Some(&starred) = self.starred.get(id) {
            return starred;
        }
        let pages = self.page.iter().chain(&self.behind);
        self.known
            .iter()
            .flat_map(|(_, entries, _)| entries)
            .chain(&self.rows)
            .chain(pages.flat_map(|p| &p.entries))
            .find_map(|e| match e {
                Entry::Song(t) if t.catalog_id.as_deref() == Some(id) => Some(t.favorite),
                _ => None,
            })
            .unwrap_or(false)
    }

    pub fn progress(&self) -> f32 {
        match self.snap.duration_ms {
            0 => 0.0,
            d => (self.snap.position_ms as f32 / d as f32).clamp(0.0, 1.0),
        }
    }
}

/// `m:ss`, or `h:mm:ss` for the rare track that needs it.
pub fn clock(ms: u64) -> String {
    let total = ms / 1000;
    let (h, m, s) = (total / 3600, (total % 3600) / 60, total % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_for_a_section_already_left_does_not_land() {
        let mut state = State {
            place: Place::Section(Section::Albums),
            ..Default::default()
        };
        state.on_event(Event::Rows {
            view: Section::Songs,
            entries: Vec::new(),
            total: 9,
        });
        assert_eq!(state.total, 0);
    }

    #[test]
    fn a_page_that_answers_before_it_is_shown_is_kept() {
        let mut state = State::default();
        let header = || {
            Entry::Artist(slipmat_core::music::types::Artist {
                id: "1".into(),
                name: "A".into(),
                artwork: None,
                genres: String::new(),
                library: false,
            })
        };
        state.begin_opening();
        state.on_event(Event::Page {
            kind: slipmat_core::ipc::PageKind::Artist,
            id: "1".into(),
            header: header(),
            entries: vec![header()],
        });
        state.show_page(header());
        assert_eq!(state.page.as_ref().map(|p| p.entries.len()), Some(1));
        assert!(!state.opening);
    }

    #[test]
    fn an_answer_for_another_section_is_kept_for_arriving_there() {
        let mut state = State {
            place: Place::Section(Section::Albums),
            ..Default::default()
        };
        state.on_event(Event::Rows {
            view: Section::Songs,
            entries: Vec::new(),
            total: 9,
        });
        assert_eq!(state.known(Section::Songs).map(|(_, total)| total), Some(9));
    }

    #[test]
    fn results_for_an_abandoned_query_are_dropped() {
        let mut state = State {
            place: Place::Catalog,
            catalog_query: "now".into(),
            searching: true,
            ..Default::default()
        };
        state.on_event(Event::Results {
            query: "before".into(),
            entries: Vec::new(),
            offset: 0,
            more: false,
        });
        assert!(state.searching);
    }

    #[test]
    fn lines_arriving_for_the_same_track_change_the_shape() {
        // The daemon announces a track as "looking" and then sends its lines
        // under the same id; the second must still read as a change.
        let mut state = State::default();
        state.on_event(Event::Lyrics {
            track_id: Some("t".into()),
            lyrics: None,
        });
        let looking = state.lyrics_shape();
        let lines = slipmat_core::lyrics::parse_lrc("[00:01.00]a\n[00:02.00]b");
        state.on_event(Event::Lyrics {
            track_id: Some("t".into()),
            lyrics: lines,
        });
        assert_ne!(state.lyrics_shape(), looking);
    }

    #[test]
    fn a_daemon_that_refuses_ends_the_wait_for_recently_added() {
        let mut state = State {
            recent_loading: true,
            ..Default::default()
        };
        state.on_event(Event::Error {
            detail: "unreadable request: unknown variant `recentlyAdded`".into(),
        });
        assert!(!state.recent_loading);
        assert!(
            state
                .recent_error
                .as_deref()
                .is_some_and(|e| e.contains("Restart"))
        );
    }

    #[test]
    fn lyrics_for_another_track_are_not_shown() {
        let mut state = State::default();
        state.snap.track_id = Some("now".into());
        state.on_event(Event::Lyrics {
            track_id: Some("before".into()),
            lyrics: Some(Lyrics::default()),
        });
        assert!(state.current_lyrics().is_none());
    }

    #[test]
    fn back_from_a_page_opened_on_a_page_returns_to_that_page() {
        let album = || {
            Entry::Album(slipmat_core::music::types::Album {
                id: "a".into(),
                date_added: String::new(),
                name: "The Album".into(),
                artist: "Someone".into(),
                artwork: None,
                year: String::new(),
                track_count: 1,
                library: false,
            })
        };
        let artist = || {
            Entry::Artist(slipmat_core::music::types::Artist {
                id: "b".into(),
                name: "Someone".into(),
                artwork: None,
                genres: String::new(),
                library: false,
            })
        };
        let mut state = State {
            place: Place::Recent,
            ..Default::default()
        };
        state.begin_opening();
        state.show_page(album());
        state.on_event(Event::Page {
            kind: slipmat_core::ipc::PageKind::Album,
            id: "a".into(),
            header: album(),
            entries: Vec::new(),
        });
        state.begin_opening();
        state.show_page(artist());
        state.page_back();
        assert_eq!(
            state.page.as_ref().map(|p| p.header.title().to_owned()),
            Some("The Album".to_owned())
        );
        assert!(!state.opening, "the artist's late answer must not land");
        state.page_back();
        assert!(state.page.is_none());
        assert_eq!(state.place, Place::Recent);
    }
}
