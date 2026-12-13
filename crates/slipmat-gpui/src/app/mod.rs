// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The window: a sidebar of places, the list beside it, the player across the
//! bottom, and the lyrics page that takes the main area over.
//!
//! **One entity, drawn whole.** The state is small and every part of the
//! window reads the same snapshot, so splitting it into child views would only
//! add the plumbing between them. Each region is a method returning an element,
//! in the sibling module that owns it.

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt;
use gpui::{
    AnyElement, AppContext, Bounds, Context, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, ListAlignment, ListState, MouseDownEvent, ParentElement,
    Pixels, Render, StatefulInteractiveElement, Styled, StyledImage, Window, actions, div, px,
};
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{Event, PlayMode, Request, Stage, Transport, View as Section};

use crate::art::Art;
use crate::input::{SearchEvent, SearchInput};
use crate::link::{self, Incoming, Link};
use crate::state::{Place, State};
use crate::theme::{self, FONT, accent, bright, muted};
use slipmat_core::sort::SortBy;

mod account;
mod library;
mod lyrics;
mod motion;
mod parts;
mod player;
mod playlists;
mod queueing;
mod sidebar;

actions!(
    slipmat,
    [
        PlayPause,
        NextTrack,
        PreviousTrack,
        SeekForward,
        SeekBack,
        VolumeUp,
        VolumeDown,
        ShowSongs,
        ShowAlbums,
        ShowArtists,
        ShowPlaylists,
        ShowQueue,
        ShowLyrics,
        ShowCatalog,
        FocusSearch,
        Back,
        Quit,
    ]
);

/// How long the clock sleeps when nothing on screen is due to move: paused,
/// or nothing playing. Waking costs nothing; drawing is what costs.
const IDLE: Duration = Duration::from_millis(500);
/// How often the playing row's bars change height: lively enough to read as
/// moving, rare enough to cost little.
const BAR_STEP_MS: u64 = 150;
const SEEK_STEP_MS: i64 = 5_000;
const VOLUME_STEP: f64 = 0.05;

pub struct Slipmat {
    state: State,
    link: Link,
    focus: FocusHandle,
    search: gpui::Entity<SearchInput>,
    lyric_list: ListState,
    /// The line the lyrics were last scrolled to, so they scroll once per
    /// line rather than on every frame.
    scrolled_to: Option<usize>,
    /// A scroll of the lyrics in progress: when it began, how far it goes,
    /// and how far it has gone.
    glide: Option<(std::time::Instant, Pixels, Pixels)>,
    /// How large the lyrics page is drawn, from the room it has. A change
    /// re-lays the lines, since every one of them changes height.
    lyric_scale: f32,
    /// Where the seek and volume bars were last laid out, so a click can be
    /// turned into a value.
    seek_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    volume_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    art: Art,
    /// The background picture as drawn: the scaled copy, once it is made.
    backdrop: Option<std::path::PathBuf>,
    /// The app icon a person chose, as kept; `None` is the shipped one.
    app_icon: Option<std::path::PathBuf>,
    /// Why the last icon change did not take, until the next one.
    icon_failed: Option<String>,
    /// The cover the accent was last taken from.
    accent_for: Option<String>,
    /// Sign out was pressed once; the second press is the one that counts.
    confirm_sign_out: bool,
    /// The same, for removing this library album.
    confirm_remove: Option<String>,
    /// Every picture drawn goes through this, so decoded covers stay within
    /// a budget instead of piling up in gpui's own cache.
    covers: gpui::Entity<crate::covers::Covers>,
    settings: crate::settings::Settings,
    /// The page on screen leaving, and where to once it has.
    leaving: Option<motion::Leaving>,
    /// Which way the page on screen arrived, and a count of arrivals that
    /// keys its animation.
    arriving: motion::Way,
    arrival: u64,
    /// Counts keystrokes in the search field, so only the last one before
    /// a pause asks Apple.
    typed: u64,
    /// Counts pages asked for, so only the latest one can time out.
    asked: u64,
    /// A song's right-click menu, while it is open.
    row_menu: Option<queueing::RowMenu>,
    /// A line over the player saying what just happened, and a count of
    /// them so only the latest one's timer clears it.
    saying: Option<String>,
    said: u64,
    fp_username: gpui::Entity<SearchInput>,
    fp_password: gpui::Entity<SearchInput>,
    fp_code: gpui::Entity<SearchInput>,
    /// A new playlist's name being typed, and the dialog that asks for it.
    playlist_name: gpui::Entity<SearchInput>,
    naming: Option<playlists::Naming>,
    /// The playlist song rows add to with one click, while that is on.
    adding_to: Option<slipmat_core::ipc::PlaylistChoice>,
}

/// How long a page may take before it says it is not coming.
const PAGE_PATIENCE: Duration = Duration::from_secs(20);

/// How long typing has to pause before Apple is asked: long enough that a
/// word typed at speed is one request, short enough to feel live.
const SEARCH_PAUSE: Duration = Duration::from_millis(280);

impl Slipmat {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings = crate::settings::Settings::load();
        theme::set_background(settings.background);
        let (link, mut events) = link::connect();
        link.send(browse(Section::Songs, "", (SortBy::Title, false)));

        let search = cx.new(|cx| {
            let mut input = SearchInput::new(cx);
            input.set_placeholder("Search library or Apple Music");
            input
        });
        cx.subscribe_in(&search, window, |this, _, event, window, cx| {
            this.on_search(event, window, cx)
        })
        .detach();

        cx.spawn_in(window, async move |this, cx| {
            while let Some(message) = events.next().await {
                let keep = this.update_in(cx, |this, window, cx| {
                    match message {
                        Incoming::Event(event) if matches!(*event, Event::Raise) => {
                            window.activate_window();
                        }
                        Incoming::Event(event) if matches!(*event, Event::Quitting) => {
                            cx.quit();
                        }
                        Incoming::Event(event) => {
                            let lyrics_before = this.state.lyrics_shape();
                            let seen = this.state.on_screen();
                            let snapshot = matches!(*event, Event::Snapshot(_));
                            // Signing in or out, and a library that changed,
                            // change what the account says.
                            let account_moved =
                                matches!(*event, Event::Stage(_) | Event::LibraryChanged);
                            // What nothing else will show: a refusal that
                            // answers no page being opened, such as a queue
                            // insert MusicKit turned down.
                            if let Event::Error { detail } = &*event
                                && !this.state.opening
                                && !this.state.recent_loading
                            {
                                this.say(detail.clone(), cx);
                            }
                            if let Event::Notice { text } = &*event {
                                this.say(text.clone(), cx);
                            }
                            this.state.on_event(*event);
                            if this.state.lyrics_shape() != lyrics_before {
                                this.reset_lyrics();
                            }
                            this.follow_cover(cx);
                            if account_moved {
                                this.send(Request::Account);
                                this.send(Request::EditablePlaylists);
                            }
                            // Snapshots come several times a second and the
                            // clock between them is ours: only one that
                            // changes something visible is worth a frame.
                            if !snapshot || this.state.on_screen() != seen {
                                cx.notify();
                            }
                        }
                        Incoming::Lost(why) => {
                            this.state.lost = Some(why);
                            cx.notify();
                        }
                    }
                });
                if keep.is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            loop {
                let due = this
                    .read_with(cx, |this, _| this.next_change())
                    .ok()
                    .flatten();
                cx.background_executor().timer(due.unwrap_or(IDLE)).await;
                let alive = this.update(cx, |this, cx| {
                    if due.is_some() && this.state.snap.playing {
                        this.state.advance();
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let (art, mut landed) = Art::start();
        cx.spawn(async move |this, cx| {
            while let Some(cover) = landed.next().await {
                let alive = this.update(cx, |this, cx| {
                    this.art.land(cover);
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        let fp_username = cx.new(|cx| {
            let mut input = SearchInput::new(cx);
            input.set_placeholder("Apple ID");
            input
        });
        let fp_password = cx.new(|cx| {
            let mut input = SearchInput::new(cx);
            input.set_placeholder("Password");
            input
        });
        let fp_code = cx.new(|cx| {
            let mut input = SearchInput::new(cx);
            input.set_placeholder("Verification code");
            input
        });

        cx.subscribe_in(&fp_username, window, |this, _, event, _, cx| {
            if let SearchEvent::Submitted(_) = event {
                this.fairplay_submit(cx);
            }
        })
        .detach();
        cx.subscribe_in(&fp_password, window, |this, _, event, _, cx| {
            if let SearchEvent::Submitted(_) = event {
                this.fairplay_submit(cx);
            }
        })
        .detach();
        cx.subscribe_in(&fp_code, window, |this, _, event, _, cx| {
            if let SearchEvent::Submitted(_) = event {
                this.fairplay_submit_code(cx);
            }
        })
        .detach();

        let playlist_name = cx.new(|cx| {
            let mut input = SearchInput::new(cx);
            input.set_placeholder("Playlist name");
            input
        });
        cx.subscribe_in(
            &playlist_name,
            window,
            |this, _, event, window, cx| match event {
                SearchEvent::Submitted(_) => this.create_named(window, cx),
                SearchEvent::Cancelled => this.cancel_naming(window, cx),
                SearchEvent::Changed(_) => {}
            },
        )
        .detach();

        let focus = cx.focus_handle();
        window.focus(&focus);
        let mut this = Self {
            state: State::default(),
            link,
            focus,
            search,
            lyric_list: ListState::new(0, ListAlignment::Top, px(400.)),
            scrolled_to: None,
            lyric_scale: 1.,
            glide: None,
            seek_bounds: Rc::new(Cell::new(None)),
            volume_bounds: Rc::new(Cell::new(None)),
            art,
            backdrop: None,
            app_icon: slipmat_core::app_icon::current(),
            icon_failed: None,
            accent_for: None,
            confirm_sign_out: false,
            confirm_remove: None,
            covers: crate::covers::Covers::new(cx),
            row_menu: None,
            saying: None,
            said: 0,
            settings,
            leaving: None,
            fp_username,
            fp_password,
            fp_code,
            playlist_name,
            naming: None,
            adding_to: None,
            arriving: motion::Way::Across,
            arrival: 0,
            typed: 0,
            asked: 0,
        };
        this.scale_backdrop(cx);
        this
    }

    /// Change the background, keep the choice, and work the accent out again:
    /// a light ground wants a darker accent than a dark one.
    pub(super) fn set_background(&mut self, background: theme::Background, cx: &mut Context<Self>) {
        self.settings.background = background;
        self.settings.save();
        theme::set_background(background);
        self.accent_for = None;
        self.follow_cover(cx);
        cx.notify();
    }

    /// Ask for a picture with the desktop's own file chooser, and make it the
    /// background when one is picked.
    pub(super) fn choose_image(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as background".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.settings.image = Some(path);
                this.set_background(theme::Background::Image, cx);
                this.scale_backdrop(cx);
            });
        })
        .detach();
    }

    /// Ask for a picture and make it the app's icon everywhere it is shown.
    pub(super) fn choose_app_icon(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as icon".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let Ok(work) = this.update(cx, |_, cx| {
                cx.background_executor()
                    .spawn(async move { slipmat_core::app_icon::set(&path) })
            }) else {
                return;
            };
            let kept = work.await;
            let _ = this.update(cx, |this, cx| this.icon_changed(kept.map(Some), cx));
        })
        .detach();
    }

    pub(super) fn reset_app_icon(&mut self, cx: &mut Context<Self>) {
        let result = slipmat_core::app_icon::reset().map(|()| None);
        self.icon_changed(result, cx);
    }

    fn icon_changed(
        &mut self,
        result: anyhow::Result<Option<std::path::PathBuf>>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(kept) => {
                self.app_icon = kept;
                self.icon_failed = None;
            }
            Err(err) => {
                eprintln!("slipmat-gpui: app icon: {err:#}");
                self.icon_failed = Some(format!("{err:#}"));
            }
        }
        self.send(Request::IconChanged);
        cx.notify();
    }

    /// Make the copy of the chosen picture that is drawn, off the window's
    /// thread. Until it lands, the ground shows alone.
    pub(super) fn scale_backdrop(&mut self, cx: &mut Context<Self>) {
        self.backdrop = None;
        let Some(original) = self.settings.image.clone() else {
            return;
        };
        let scaling = cx
            .background_executor()
            .spawn(async move { crate::picture::scaled(&original) });
        cx.spawn(async move |this, cx| {
            let scaled = scaling.await;
            let _ = this.update(cx, |this, cx| {
                match scaled {
                    Ok(path) => this.backdrop = Some(path),
                    Err(err) => eprintln!("slipmat-gpui: no background picture: {err:#}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Take the accent from the cover, when the cover changes. Decoding it
    /// is a few milliseconds of work, done off the window's thread.
    fn follow_cover(&mut self, cx: &mut Context<Self>) {
        let cover = self.state.snap.art_path.clone();
        if cover == self.accent_for {
            return;
        }
        self.accent_for = cover.clone();
        let Some(path) = cover else {
            theme::set_accent(None);
            return;
        };
        let ground = theme::ground_bytes();
        let work = cx.background_executor().spawn({
            let path = path.clone();
            async move { slipmat_core::accent::from_cover(path.as_ref(), ground) }
        });
        cx.spawn(async move |this, cx| {
            let colour = work.await;
            let _ = this.update(cx, |this, cx| {
                // A track skipped while this was decoding has its own cover.
                if this.accent_for.as_deref() == Some(path.as_str()) {
                    theme::set_accent(colour);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// When the screen next changes on its own: the clock's next second, or
    /// on the lyrics page the next line, whichever is sooner. `None` while
    /// nothing is playing, when nothing moves at all.
    ///
    /// **Woken for a change, not on a beat.** Redrawing four times a second
    /// whatever happened — twenty on the lyrics page — was most of what this
    /// window cost while music played; the clock only shows seconds, and a
    /// lyric only changes at a line.
    fn next_change(&self) -> Option<Duration> {
        let snap = &self.state.snap;
        if !snap.playing {
            return None;
        }
        let at = snap.position_ms;
        let mut wait = 1_000 - at % 1_000;
        // The playing row's bars step with the ticker where a list could be
        // showing them; see `library::bars`.
        if matches!(
            self.state.place,
            Place::Section(_) | Place::Queue | Place::Catalog | Place::Recent
        ) {
            wait = wait.min(BAR_STEP_MS);
        }
        if self.state.place == Place::Lyrics
            && let Some(next) = self
                .state
                .current_lyrics()
                .and_then(|l| l.lines.iter().find(|line| line.at_ms > at))
        {
            wait = wait.min(next.at_ms - at);
        }
        Some(Duration::from_millis(wait.max(5)))
    }

    fn reset_lyrics(&mut self) {
        let count = self.state.lyrics.as_ref().map_or(0, |l| l.lines.len());
        self.lyric_list.reset(count);
        self.scrolled_to = None;
    }

    fn send(&self, request: Request) {
        self.link.send(request);
    }

    fn transport(&self, transport: Transport) {
        self.send(Request::Transport(transport));
    }

    fn fairplay_submit(&mut self, cx: &mut Context<Self>) {
        let username = self.fp_username.read(cx).text().to_owned();
        let password = self.fp_password.read(cx).text().to_owned();
        if username.is_empty() || password.is_empty() {
            return;
        }
        self.state.fairplay_authenticating = true;
        self.state.fairplay_error = None;
        self.send(Request::FairPlayAuth { username, password });
        cx.notify();
    }

    fn fairplay_submit_code(&mut self, cx: &mut Context<Self>) {
        let code = self.fp_code.read(cx).text().to_owned();
        if code.is_empty() {
            return;
        }
        self.state.fairplay_challenge = None;
        self.send(Request::FairPlayChallengeReply { code });
        cx.notify();
    }

    /// Go to a place in the sidebar: the page on screen leaves first.
    fn go(&mut self, place: Place, cx: &mut Context<Self>) {
        if place == self.state.place && self.state.page.is_none() && self.leaving.is_none() {
            return;
        }
        self.ask_for(place);
        self.navigate(motion::Nav::Place(place), motion::Way::Across, cx);
    }

    /// Ask the daemon for what `place` shows, the moment it is clicked: the
    /// page on screen leaving is then time the answer already has, instead of
    /// time before the question is even sent.
    fn ask_for(&self, place: Place) {
        match place {
            Place::Section(section) => {
                // Staying in a section (closing a page over it) keeps what
                // was typed and chosen; arriving starts it afresh.
                let (filter, sort) = if place == self.state.place {
                    (self.state.filter.as_str(), self.state.sort)
                } else {
                    ("", (SortBy::for_view(section)[0], false))
                };
                self.send(browse(section, filter, sort));
            }
            Place::Recent => self.send(Request::RecentlyAdded),
            Place::Account => self.send(Request::Account),
            _ => {}
        }
    }

    /// Back out of an opened album, playlist or artist.
    fn back(&mut self, cx: &mut Context<Self>) {
        if self.state.page.is_some() {
            self.navigate(motion::Nav::Back, motion::Way::Back, cx);
        }
    }

    fn go_now(&mut self, place: Place, cx: &mut Context<Self>) {
        if place != self.state.place {
            // A filter belongs to the list it was typed for; arriving
            // somewhere else starts with the field empty.
            self.state.filter.clear();
            // The catalog keeps the question it was asked; everywhere else
            // starts with the field empty.
            let keep = if place == Place::Catalog {
                self.state.catalog_query.clone()
            } else {
                String::new()
            };
            self.search
                .update(cx, |input, cx| input.set_text(&keep, cx));
            if let Place::Section(section) = place {
                self.state.sort = (SortBy::for_view(section)[0], false);
            }
        }
        // Asked for already, by `go`. A section arrives drawn from what it
        // last held — the answer, if it came while the old page left, or
        // the previous visit's — and the fresh answer replaces it.
        if let Place::Section(section) = place
            && self.state.place != place
        {
            let (rows, total) = self.state.known(section).unwrap_or_default();
            self.state.rows = rows;
            self.state.total = total;
        }
        if place == Place::Recent {
            self.state.recent_loading = self.state.recent.is_empty();
        }
        self.state.close_page();
        self.confirm_sign_out = false;
        if place == Place::Lyrics {
            self.scrolled_to = None;
        }
        self.state.place = place;
        cx.notify();
    }

    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.state.list().get(index) else {
            return;
        };
        if entry.page_target().is_some() {
            let entry = entry.clone();
            // Asked for now, while the page on screen leaves, so the time
            // the transition takes is time the fetch already has.
            if let Some((kind, id)) = entry.page_target() {
                self.ask_for_page(Request::Open { kind, id }, cx);
            }
            self.navigate(motion::Nav::Open(Box::new(entry)), motion::Way::Forward, cx);
            return;
        }
        let clicked = entry.catalog_id().map(str::to_owned);
        let (ids, index) = self.state.queue_from(index);
        if !ids.is_empty() {
            self.send(Request::Play {
                ids,
                index,
                start: PlayMode::Clicked,
            });
            self.show_starting(clicked, cx);
        }
    }

    /// Mark the clicked row as the one playing at once, and let the mark go
    /// if the player never confirms it — an unplayable song, a lost daemon.
    fn show_starting(&mut self, clicked: Option<String>, cx: &mut Context<Self>) {
        self.state.starting = clicked.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(5))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.state.starting == clicked {
                    this.state.starting = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Show an album, playlist or artist: drawn at once from the row that was
    /// clicked, so the page has its cover and name while its tracks arrive.
    fn open_now(&mut self, entry: Entry, _cx: &mut Context<Self>) {
        // A page is drawn over a list; from the queue, the lyrics or the
        // account it opens over the catalog, which `back` then shows.
        if !matches!(
            self.state.place,
            Place::Section(_) | Place::Catalog | Place::Recent
        ) {
            self.state.place = Place::Catalog;
        }
        self.state.show_page(entry);
    }

    /// Step to the section's next way of ordering, and ask again.
    fn cycle_sort(&mut self, cx: &mut Context<Self>) {
        let Place::Section(section) = self.state.place else {
            return;
        };
        let options = SortBy::for_view(section);
        let at = options
            .iter()
            .position(|s| *s == self.state.sort.0)
            .unwrap_or(0);
        self.state.sort = (options[(at + 1) % options.len()], false);
        self.send(browse(section, &self.state.filter, self.state.sort));
        cx.notify();
    }

    fn on_search(&mut self, event: &SearchEvent, window: &mut Window, cx: &mut Context<Self>) {
        match (event, self.state.place) {
            // The library narrows as you type: the daemon filters its own
            // cache, so a keystroke costs a local round trip and nothing more.
            (SearchEvent::Changed(text), Place::Section(section)) => {
                self.state.filter = text.clone();
                self.state.close_page();
                self.send(browse(section, text, self.state.sort));
            }
            // Anywhere else Apple is asked as you type — once typing pauses,
            // so a word is one request rather than one per letter.
            (SearchEvent::Changed(text), _) => {
                self.typed += 1;
                let (ticket, text) = (self.typed, text.clone());
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SEARCH_PAUSE).await;
                    let _ = this.update(cx, |this, cx| {
                        if this.typed == ticket {
                            this.search_catalog(&text, cx);
                        }
                    });
                })
                .detach();
            }
            // Enter asks at once, from wherever the field is used.
            (SearchEvent::Submitted(text), _) => {
                self.typed += 1;
                self.search_catalog(text, cx);
            }
            (SearchEvent::Cancelled, _) => window.focus(&self.focus),
        }
        cx.notify();
    }

    /// Ask Apple for `text`, and show the answer on the catalog page.
    fn search_catalog(&mut self, text: &str, cx: &mut Context<Self>) {
        let query = text.trim();
        if query == self.state.catalog_query && !self.state.found.is_empty() {
            return;
        }
        self.state.catalog_query = query.to_owned();
        self.state.found.clear();
        self.state.searching = !query.is_empty();
        if !query.is_empty() {
            self.send(Request::Search {
                query: query.to_owned(),
                filter: Default::default(),
                offset: 0,
            });
        }
        if self.state.place != Place::Catalog || self.state.page.is_some() {
            self.state.filter.clear();
            self.go(Place::Catalog, cx);
        }
        cx.notify();
    }

    /// Ask for a page. If nothing has answered in a while, the page says so
    /// rather than reading "Opening…" for ever.
    fn ask_for_page(&mut self, request: Request, cx: &mut Context<Self>) {
        self.state.begin_opening();
        self.asked += 1;
        let ticket = self.asked;
        self.send(request);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAGE_PATIENCE).await;
            let _ = this.update(cx, |this, cx| {
                if this.asked == ticket && this.state.opening {
                    this.state.opening = false;
                    this.state.page_error = Some("Apple Music did not answer. Try again.".into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Open the page of the artist a track credits. The daemon finds who
    /// that is; the page shows the name at once and fills when it answers.
    pub(super) fn open_artist(&mut self, name: String, cx: &mut Context<Self>) {
        let name = name.trim().to_owned();
        if name.is_empty() {
            return;
        }
        self.ask_for_page(Request::OpenArtist { name: name.clone() }, cx);
        let header = Entry::Artist(slipmat_core::music::types::Artist {
            id: String::new(),
            name,
            artwork: None,
            genres: String::new(),
            library: false,
        });
        self.navigate(
            motion::Nav::Open(Box::new(header)),
            motion::Way::Forward,
            cx,
        );
    }

    fn seek_by(&mut self, delta: i64) {
        let target = (self.state.snap.position_ms as i64 + delta).max(0) as u64;
        self.transport(Transport::Seek {
            position_ms: target,
        });
    }

    fn volume_by(&mut self, delta: f64) {
        let volume = (self.state.snap.volume + delta).clamp(0.0, 1.0);
        self.state.snap.volume = volume;
        self.transport(Transport::SetVolume { volume });
    }

    fn seek_to_click(&mut self, event: &MouseDownEvent) {
        if self.state.snap.duration_ms == 0 {
            return;
        }
        if let Some(fraction) = along(self.seek_bounds.get(), event) {
            self.transport(Transport::Seek {
                position_ms: (fraction * self.state.snap.duration_ms as f64) as u64,
            });
        }
    }

    fn volume_to_click(&mut self, event: &MouseDownEvent) {
        if let Some(volume) = along(self.volume_bounds.get(), event) {
            self.state.snap.volume = volume;
            self.transport(Transport::SetVolume { volume });
        }
    }
}

/// How far along a bar a click landed, from 0 at its left to 1 at its right.
fn along(bounds: Option<Bounds<Pixels>>, event: &MouseDownEvent) -> Option<f64> {
    let bounds = bounds?;
    let width = f32::from(bounds.size.width);
    (width > 0.)
        .then(|| (f32::from(event.position.x - bounds.origin.x) / width).clamp(0., 1.) as f64)
}

fn browse(view: Section, query: &str, (sort, reverse): (SortBy, bool)) -> Request {
    Request::Browse {
        view,
        query: query.to_owned(),
        offset: 0,
        // The daemon answers from its own cache, so the whole section costs
        // no more than a page of it.
        limit: 0,
        sort,
        reverse,
    }
}

impl Render for Slipmat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let leaving = self.step_leaving(window, cx);
        let main = match (&self.state.stage, &self.state.lost) {
            (_, Some(why)) => notice(why.clone(), None, cx),
            // Signed out only: while the engine starts, the cached library is
            // what shows, not a sign-in screen for an account already signed in.
            (Stage::SignedOut, _) => self.sign_in_page(cx),
            (Stage::Broken { detail }, _) => {
                notice(format!("Playback unavailable: {detail}"), None, cx)
            }
            _ if self.state.fairplay_needed => self.fairplay_auth_page(cx),
            _ => match self.state.place {
                Place::Lyrics => self.lyrics_page(window, cx),
                Place::Queue => self.queue_page(window, cx),
                Place::Section(_) | Place::Catalog | Place::Recent => self.section_page(window, cx),
                Place::Account => self.account_page(cx),
            },
        };
        let main = if self.leaving.is_some() {
            self.leaving_style(main, leaving)
        } else {
            self.arriving_style(main).into_any_element()
        };

        let app = div()
            .id("slipmat")
            .key_context("Slipmat")
            .track_focus(&self.focus)
            .on_action(
                cx.listener(|this, _: &PlayPause, _, _| this.transport(Transport::PlayPause)),
            )
            .on_action(cx.listener(|this, _: &NextTrack, _, _| this.transport(Transport::Next)))
            .on_action(
                cx.listener(|this, _: &PreviousTrack, _, _| this.transport(Transport::Previous)),
            )
            .on_action(cx.listener(|this, _: &SeekForward, _, _| this.seek_by(SEEK_STEP_MS)))
            .on_action(cx.listener(|this, _: &SeekBack, _, _| this.seek_by(-SEEK_STEP_MS)))
            .on_action(cx.listener(|this, _: &VolumeUp, _, _| this.volume_by(VOLUME_STEP)))
            .on_action(cx.listener(|this, _: &VolumeDown, _, _| this.volume_by(-VOLUME_STEP)))
            .on_action(
                cx.listener(|this, _: &ShowSongs, _, cx| {
                    this.go(Place::Section(Section::Songs), cx)
                }),
            )
            .on_action(cx.listener(|this, _: &ShowAlbums, _, cx| {
                this.go(Place::Section(Section::Albums), cx)
            }))
            .on_action(cx.listener(|this, _: &ShowArtists, _, cx| {
                this.go(Place::Section(Section::Artists), cx)
            }))
            .on_action(cx.listener(|this, _: &ShowPlaylists, _, cx| {
                this.go(Place::Section(Section::Playlists), cx)
            }))
            .on_action(cx.listener(|this, _: &ShowQueue, _, cx| this.go(Place::Queue, cx)))
            .on_action(cx.listener(|this, _: &ShowLyrics, _, cx| this.go(Place::Lyrics, cx)))
            .on_action(cx.listener(|this, _: &ShowCatalog, window, cx| {
                this.go(Place::Catalog, cx);
                window.focus(&this.search.focus_handle(cx));
            }))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if !matches!(this.state.place, Place::Section(_) | Place::Catalog) {
                    this.go(Place::Section(Section::Songs), cx);
                }
                window.focus(&this.search.focus_handle(cx));
            }))
            .on_action(cx.listener(|this, _: &Back, _, cx| this.back(cx)))
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .bg(theme::base())
            .text_color(bright())
            .font_family(FONT)
            .text_size(px(13.))
            .children(self.backdrop())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(self.sidebar(cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .children(self.adding_banner(cx))
                            .child(div().flex_1().min_h_0().child(main)),
                    ),
            )
            .child(self.player(cx))
            .children(self.saying_layer())
            .children(self.row_menu_layer(cx))
            .children(self.naming_layer(cx));
        gpui::image_cache(self.covers.clone())
            .size_full()
            .child(app)
    }
}

impl Slipmat {
    /// What lies under every region, painted first: the ground — tinted by
    /// the cover, for that background — and under it the chosen picture,
    /// when there is one, which the ground then veils.
    fn backdrop(&self) -> Vec<AnyElement> {
        let mut layers = Vec::new();
        if theme::background() == theme::Background::Image
            && let Some(path) = self.backdrop.clone()
        {
            layers.push(
                gpui::img(path)
                    .absolute()
                    .size_full()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
            );
        }
        layers.push(
            div()
                .absolute()
                .size_full()
                .bg(theme::ground())
                .into_any_element(),
        );
        layers
    }
}

/// A centred message, with an action under it when there is one to take.
fn notice(
    text: String,
    action: Option<(&'static str, Request)>,
    cx: &mut Context<Slipmat>,
) -> AnyElement {
    let mut column = div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_4()
        .child(div().text_color(muted()).text_size(px(15.)).child(text));
    if let Some((label, request)) = action {
        column = column.child(
            div()
                .id("notice-action")
                .px_5()
                .py_2()
                .bg(accent())
                .text_color(theme::base())
                .font_weight(FontWeight::BOLD)
                .cursor_pointer()
                .child(label)
                .on_click(cx.listener(move |this, _, _, _| this.send(request.clone()))),
        );
    }
    column.into_any_element()
}
