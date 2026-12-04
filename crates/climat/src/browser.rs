// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The library pane: four sections, a filter, and what a row leads to.
//!
//! Rows come from the daemon's cache, which is why a section switch is instant
//! and a filter can run on every keystroke — nothing here is a round trip to
//! Apple. Opening an album *is* one, so a page shows what it has and says when
//! it is still coming.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use slipmat_core::entry::Entry;
use slipmat_core::ipc::{CatalogFilter, View};
use slipmat_core::sort::SortBy;

use crate::theme::{accent as ACCENT, bright as BRIGHT, dim as DIM, surface as SURFACE};
use crate::ui::{clock, cursor, fit, row_styles, split};
use crate::{art, cover};

/// The sections, in the order `1`–`4` select them.
pub const SECTIONS: [(View, &str); 4] = [
    (View::Songs, "Songs"),
    (View::Albums, "Albums"),
    (View::Artists, "Artists"),
    (View::Playlists, "Playlists"),
];

/// What the pane is showing: a section of the library, all of Apple Music, or a
/// page opened from either.
#[derive(Clone)]
pub enum Showing {
    Library,
    /// Catalog results. **Nothing is fetched until it is asked for** — every
    /// query here is a request to Apple, where a library filter is a read of
    /// the daemon's own cache.
    Catalog {
        searching: bool,
    },
    /// Albums and playlists added lately, in Apple's own order. One request
    /// to Apple per visit; `loading` until the first answer is in.
    Recent {
        loading: bool,
    },
    /// An album, artist or playlist. `header` is `None` until the daemon
    /// answers, so an opening page says whose it is rather than going blank.
    Page {
        title: String,
        subtitle: String,
        loading: bool,
    },
}

pub struct Browser {
    pub view: View,
    pub rows: Vec<Entry>,
    pub cursor: usize,
    pub showing: Showing,
    /// The text narrowing each list, **kept per tab**.
    ///
    /// One shared string meant a filter typed on Songs followed you to Albums,
    /// to Playlists, and to the queue — which has no filtering at all and sat
    /// there showing a box full of somebody else's search. A filter belongs to
    /// the list it was typed for, the same way a sort does.
    ///
    /// Five slots: the four library sections and the catalog, whose text is not
    /// a filter but a question already asked of Apple — losing it on the way to
    /// the queue and back would mean asking again.
    filters: [String; 5],
    /// Whether the field has the keyboard. `/` opens it; Esc closes it and
    /// clears it, because a filter you cannot see is a list that is lying about
    /// what the library holds.
    pub typing: bool,
    /// What Apple last answered, kept apart from `rows`.
    ///
    /// **The catalog owns its results.** They have to survive a trip to another
    /// tab — a search is a question already paid for — and `rows` cannot carry
    /// them, because every other tab overwrites it with a library section or an
    /// album's tracks. Sharing the one list is how a playlist's contents ended
    /// up showing under Apple Music.
    pub found: Vec<Entry>,
    /// Which kinds of thing a catalog search asks Apple for.
    ///
    /// Everything is the useful default — a few artists and albums, then songs
    /// — but looking for a record among the songs that share its name is what
    /// narrowing is for.
    pub kinds: CatalogFilter,
    /// Whether Apple has more results behind the ones on screen, and whether a
    /// page is already on its way. **Both, not one**: without the second, every
    /// keypress near the end asks again for a page already in flight.
    pub more: bool,
    pub paging: bool,
    /// What each section is ordered by, and which way round.
    ///
    /// **Per section, not one shared setting.** The keys differ because the
    /// data does — an album has a year, a playlist has neither an artist nor a
    /// year — so choosing "Recently Added" for albums must not leave songs
    /// claiming to be sorted by a date they do not carry.
    pub sorts: [(SortBy, bool); 4],
    /// Which list the first page was opened from, so `esc` goes back there
    /// rather than to the library.
    pub opened_from: Origin,
    /// The pages the one on screen was opened from, latest last: an album
    /// reached from an artist goes back to the artist, not to the list.
    behind: Vec<Behind>,
    /// What Apple last said was added lately — kept, like `found`, because
    /// `rows` belongs to whatever is on screen.
    pub recent: Vec<Entry>,
    /// How many matched before the page limit, so a truncated list says so.
    pub total: usize,
    offset: usize,
    /// Albums, artists and playlists as a grid of covers rather than a list.
    /// A choice, kept between runs; songs are always a list.
    pub grid: bool,
    /// The grid as last drawn: tiles across, rows on screen, the top row.
    /// The cursor moves by what was drawn, so the keys match the screen.
    grid_cols: usize,
    grid_rows: usize,
    grid_top: usize,
}

/// Where a page was opened from.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Origin {
    #[default]
    Library,
    Catalog,
    Recent,
}

/// A page left for another, as it was: its rows and where the cursor sat.
struct Behind {
    showing: Showing,
    rows: Vec<Entry>,
    cursor: usize,
}

/// How many pages back are remembered: far more than anyone steps through.
const PAGES_BEHIND: usize = 30;

impl Showing {
    pub fn is_catalog(&self) -> bool {
        matches!(self, Showing::Catalog { .. })
    }

    pub fn is_recent(&self) -> bool {
        matches!(self, Showing::Recent { .. })
    }

    /// Where a page opened from this list would lead back to.
    pub fn origin(&self) -> Origin {
        match self {
            Showing::Catalog { .. } => Origin::Catalog,
            Showing::Recent { .. } => Origin::Recent,
            _ => Origin::Library,
        }
    }
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            view: View::Songs,
            rows: Vec::new(),
            cursor: 0,
            showing: Showing::Library,
            filters: Default::default(),
            typing: false,
            found: Vec::new(),
            kinds: CatalogFilter::default(),
            more: false,
            paging: false,
            sorts: [(SortBy::Title, false); 4],
            opened_from: Origin::Library,
            behind: Vec::new(),
            recent: Vec::new(),
            total: 0,
            offset: 0,
            grid: false,
            grid_cols: 1,
            grid_rows: 1,
            grid_top: 0,
        }
    }
}

/// Where a section's sort lives in [`Browser::sorts`].
fn slot(view: View) -> usize {
    SECTIONS.iter().position(|(v, _)| *v == view).unwrap_or(0)
}

impl Browser {
    /// About to open a page from the one on screen, or from a list: a page
    /// is kept to come back to, a list starts the trail afresh.
    pub fn leave_for_page(&mut self) {
        match &self.showing {
            Showing::Page { loading: false, .. } => {
                self.behind.push(Behind {
                    showing: self.showing.clone(),
                    rows: std::mem::take(&mut self.rows),
                    cursor: self.cursor,
                });
                if self.behind.len() > PAGES_BEHIND {
                    self.behind.remove(0);
                }
            }
            // A page still loading was never seen; it is replaced, not kept.
            Showing::Page { .. } => {}
            _ => {
                self.opened_from = self.showing.origin();
                self.behind.clear();
            }
        }
    }

    /// Back to the page this one was opened from, if it was.
    pub fn page_back(&mut self) -> bool {
        let Some(previous) = self.behind.pop() else {
            return false;
        };
        self.showing = previous.showing;
        self.rows = previous.rows;
        self.total = self.rows.len();
        self.offset = 0;
        self.grid_top = 0;
        self.cursor = previous.cursor.min(self.rows.len().saturating_sub(1));
        true
    }

    /// Whether a page answer is one being waited for. The daemon tells every
    /// client of every page, and a late one must not replace where `esc`
    /// already went.
    pub fn awaiting_page(&self) -> bool {
        matches!(self.showing, Showing::Page { loading: true, .. })
    }

    pub fn clear_account_state(&mut self) {
        let (view, kinds, sorts, grid) = (self.view, self.kinds, self.sorts, self.grid);
        *self = Self {
            view,
            kinds,
            sorts,
            grid,
            ..Self::default()
        };
    }

    /// Which slot the text on screen belongs to.
    fn filter_slot(&self) -> usize {
        if self.showing.is_catalog() {
            SECTIONS.len()
        } else {
            slot(self.view)
        }
    }

    pub fn filter(&self) -> &str {
        &self.filters[self.filter_slot()]
    }

    pub fn filter_mut(&mut self) -> &mut String {
        let at = self.filter_slot();
        &mut self.filters[at]
    }

    pub fn sort(&self) -> (SortBy, bool) {
        self.sorts[slot(self.view)]
    }

    /// Step to the next key this section can honestly be ordered by.
    ///
    /// Returns false when there is only one — a library artist carries a name
    /// and nothing else, so there is nothing to step through and saying so
    /// beats a key that appears to do nothing.
    /// Step to the next kind of thing a catalog search asks for.
    pub fn cycle_kinds(&mut self) {
        let at = CatalogFilter::ALL
            .iter()
            .position(|k| *k == self.kinds)
            .unwrap_or(0);
        self.kinds = CatalogFilter::ALL[(at + 1) % CatalogFilter::ALL.len()];
    }

    /// Is the cursor close enough to the end to be worth asking for more?
    ///
    /// **Before it arrives, not when it lands.** A page takes a round trip to
    /// Apple, so asking at the last row means stopping at the last row.
    pub fn wants_more(&self) -> bool {
        const LOOKAHEAD: usize = 8;
        self.more
            && !self.paging
            && self.showing.is_catalog()
            && self.cursor + LOOKAHEAD >= self.rows.len()
    }

    /// The catalog's own text, wherever the cursor happens to be.
    ///
    /// Not `filter()`, which answers for the tab on screen — an answer arriving
    /// while somebody is looking at the queue still has to be matched against
    /// the question that asked for it.
    pub fn catalog_query(&self) -> &str {
        self.filters[SECTIONS.len()].trim()
    }

    /// Throw away what Apple answered, and what is on screen with it.
    pub fn forget_found(&mut self) {
        self.found.clear();
        self.restore_found();
    }

    /// What Apple answered. `showing` says whether it is also what is on
    /// screen — the results are kept either way.
    pub fn keep_found(&mut self, entries: Vec<Entry>, showing: bool) {
        self.found = entries;
        if showing {
            self.restore_found();
        }
    }

    /// Add a page to what was found, and to what is showing if it is the same.
    pub fn extend(&mut self, rows: Vec<Entry>, showing: bool) {
        self.found.extend(rows);
        if showing {
            self.restore_found();
        }
    }

    /// Put the catalog's own results back on screen.
    pub fn restore_found(&mut self) {
        self.rows = self.found.clone();
        self.total = self.rows.len();
    }

    pub fn cycle_sort(&mut self) -> bool {
        let keys = SortBy::for_view(self.view);
        if keys.len() < 2 {
            return false;
        }
        let (by, _) = self.sort();
        let next = keys[(keys.iter().position(|k| *k == by).unwrap_or(0) + 1) % keys.len()];
        self.sorts[slot(self.view)].0 = next;
        true
    }

    pub fn flip_sort(&mut self) {
        let at = slot(self.view);
        self.sorts[at].1 = !self.sorts[at].1;
    }
    pub fn replace(&mut self, rows: Vec<Entry>, total: usize) {
        self.rows = rows;
        self.total = total;
        self.cursor = self.cursor.min(self.rows.len().saturating_sub(1));
    }

    /// A new list to look at from the top — a section switch, a filter, a page.
    pub fn reset(&mut self) {
        self.cursor = 0;
        self.offset = 0;
        self.grid_top = 0;
    }

    /// Whether the list on screen is drawn as covers: chosen, and holding
    /// nothing a cover would misrepresent. A song is a row with columns.
    pub fn gridded(&self) -> bool {
        self.grid && !self.rows.is_empty() && self.rows.iter().all(|e| !matches!(e, Entry::Song(_)))
    }

    /// Up and down: a row of the list, or a row of tiles. `delta` beyond one
    /// is a page, which in a grid is the rows on screen.
    pub fn move_rows(&mut self, delta: isize) {
        if !self.gridded() {
            return self.move_cursor(delta);
        }
        let rows = if delta.abs() > 1 {
            delta.signum() * self.grid_rows.max(1) as isize
        } else {
            delta
        };
        let step = rows * self.grid_cols.max(1) as isize;
        let target = self.cursor as isize + step;
        // A step past either end stops at the end rather than not moving, so
        // the last, shorter row of tiles can always be reached.
        if (0..self.rows.len() as isize).contains(&target) || delta > 0 {
            self.move_cursor(step);
        } else {
            self.cursor = 0;
        }
    }

    pub fn move_cursor(&mut self, delta: isize) {
        if self.rows.is_empty() {
            return;
        }
        let last = self.rows.len() as isize - 1;
        self.cursor = (self.cursor as isize + delta).clamp(0, last) as usize;
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.rows.get(self.cursor)
    }

    /// The ids to send as a queue, and where the selected row lands in them.
    ///
    /// **Rows with no playable id drop out of both**, or the index would count
    /// rows the daemon is about to discard and open on the wrong track.
    pub fn queue_from_here(&self) -> (Vec<String>, usize) {
        let ids: Vec<String> = self
            .rows
            .iter()
            .filter_map(|e| e.catalog_id().map(str::to_owned))
            .collect();
        let index = self
            .rows
            .iter()
            .take(self.cursor)
            .filter(|e| e.catalog_id().is_some())
            .count();
        (ids, index)
    }

    fn scroll(&mut self, height: usize) {
        if height == 0 {
            return;
        }
        if self.cursor < self.offset {
            self.offset = self.cursor;
        } else if self.cursor >= self.offset + height {
            self.offset = self.cursor + 1 - height;
        }
        self.offset = self.offset.min(self.rows.len().saturating_sub(height));
    }
}

/// What the content area is called, and what it says about itself.
pub struct Heading {
    /// Set large at the top: the section, the page, or the queue.
    pub title: String,
    /// The line under it, for a page: whose it is.
    pub subtitle: Option<String>,
    /// Pushed to the far end: how many, and in what order.
    pub meta: String,
    /// Whether `esc` leads back somewhere, which the title says with a `‹`.
    pub back: bool,
}

/// The heading over the list. `queue` is the queue's length when the pane is
/// showing it: the browser knows nothing about the queue, but the queue lives
/// in the same place on screen.
pub fn heading(browser: &Browser, queue: Option<usize>) -> Heading {
    if let Some(n) = queue {
        return Heading {
            title: "Queue".into(),
            subtitle: None,
            meta: format!("{n} {}", if n == 1 { "track" } else { "tracks" }),
            back: false,
        };
    }
    let count = browser.total.max(browser.rows.len());
    match &browser.showing {
        Showing::Page {
            title,
            subtitle,
            loading,
        } => Heading {
            title: title.clone(),
            subtitle: Some(if *loading {
                "opening…".to_string()
            } else {
                subtitle.clone()
            })
            .filter(|s| !s.is_empty()),
            meta: if *loading {
                String::new()
            } else {
                count.to_string()
            },
            back: true,
        },
        // What Apple was asked for. A catalog list has no order of ours — it
        // comes back in Apple's — but which *kinds* it holds is a choice, and
        // the same place is where a choice belongs.
        Showing::Catalog { searching } => Heading {
            title: "Apple Music".into(),
            subtitle: None,
            meta: if *searching {
                "searching…".to_string()
            } else {
                browser.kinds.label().to_string()
            },
            back: false,
        },
        Showing::Recent { loading } => Heading {
            title: "Recently Added".into(),
            subtitle: None,
            meta: if *loading {
                "asking Apple…".to_string()
            } else {
                count.to_string()
            },
            back: false,
        },
        Showing::Library => {
            let (by, reversed) = browser.sort();
            let arrow = if reversed != by.descends_by_default() {
                "↑"
            } else {
                "↓"
            };
            let name = SECTIONS
                .iter()
                .find(|(v, _)| *v == browser.view)
                .map_or("Library", |(_, n)| n);
            Heading {
                title: name.to_string(),
                subtitle: None,
                meta: format!("{count}  ·  {} {arrow}", by.label().to_lowercase()),
                back: false,
            }
        }
    }
}

/// How many rows the search line takes, or none when it is not showing.
pub fn search_height(browser: &Browser) -> u16 {
    if browser.typing || !browser.filter().is_empty() {
        1
    } else {
        0
    }
}

/// The search line: what is typed, after a word that says where it goes.
///
/// **The word changes with the tab** because typing does two different things:
/// over the library the list narrows as you type, over Apple Music nothing
/// happens until Enter. Same field, different promise, so it says which.
pub fn search_line(browser: &Browser, width: usize) -> Line<'static> {
    let label = if browser.showing.is_catalog() {
        "search  "
    } else {
        "filter  "
    };
    // The caret follows the text, so the text is never padded before it.
    let room = width.saturating_sub(label.len() + 1);
    let typed: String = browser.filter().chars().take(room).collect();
    Line::from(vec![
        Span::styled(label, Style::from(ACCENT()).add_modifier(Modifier::BOLD)),
        Span::styled(typed, Style::from(BRIGHT())),
        Span::styled(if browser.typing { "▏" } else { "" }, Style::from(ACCENT())),
    ])
}

/// Column names over a list of songs, set where `row` sets the fields. None
/// for a list of anything else, whose rows have no columns to name.
pub fn column_header(browser: &Browser, width: usize) -> Option<Line<'static>> {
    let songs =
        !browser.rows.is_empty() && browser.rows.iter().all(|e| matches!(e, Entry::Song(_)));
    songs.then(|| {
        let cols = split(width.saturating_sub(1 + TIME), &[5, 3, 3]);
        header_line(&[
            (" ", 1),
            (" TITLE", cols[0]),
            ("ARTIST", cols[1]),
            ("ALBUM", cols[2]),
        ])
    })
}

/// The time column, right-aligned with a cell of air after it.
pub const TIME: usize = 7;

/// A row of column names, ending in the time column's.
pub fn header_line(cols: &[(&str, usize)]) -> Line<'static> {
    let style = Style::from(DIM()).add_modifier(Modifier::BOLD);
    let mut spans: Vec<Span> = cols
        .iter()
        .map(|(name, w)| Span::styled(fit(name, *w), style))
        .collect();
    spans.push(Span::styled(format!("{:>6} ", "TIME"), style));
    Line::from(spans)
}

pub fn render(frame: &mut Frame, area: Rect, browser: &mut Browser) {
    if browser.rows.is_empty() {
        let what = match &browser.showing {
            Showing::Page { loading: true, .. } => "Opening…",
            Showing::Catalog { searching: true } => "Searching Apple Music…",
            // The catalog is empty until asked, so an empty pane means "type
            // something", not "there is nothing" — two very different things to
            // read on a screen that looks identical.
            Showing::Catalog { .. } if browser.filter().is_empty() => {
                "Press / to search Apple Music"
            }
            Showing::Catalog { .. } => "Nothing on Apple Music matches",
            Showing::Recent { loading: true } => "Asking Apple…",
            Showing::Recent { .. } => "Nothing added lately",
            _ if !browser.filter().is_empty() => "Nothing matches",
            _ => "Nothing here",
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(what, Style::from(DIM())))),
            area,
        );
        return;
    }

    if browser.gridded() && grid(frame, area, browser) {
        return;
    }
    browser.grid_cols = 1;
    let height = area.height as usize;
    browser.scroll(height);
    let width = area.width as usize;
    let recent = browser.showing.is_recent();
    let rows: Vec<Line> = browser
        .rows
        .iter()
        .enumerate()
        .skip(browser.offset)
        .take(height)
        .map(|(i, entry)| row(entry, i == browser.cursor, recent, width))
        .collect();
    frame.render_widget(Paragraph::new(rows), area);
}

/// The narrowest a tile gets, and the air between tiles.
const TILE_MIN: u16 = 18;
const GAP: u16 = 2;
/// Under the cover: the title, whose it is, then air.
const UNDER: u16 = 3;

/// Covers in rows, each with its title and whose it is under it. False when
/// the pane is too short for one row of tiles, and the list is drawn instead.
fn grid(frame: &mut Frame, area: Rect, browser: &mut Browser) -> bool {
    // One cell in from the cursor column, the way the list's text sits.
    let left = area.x + 1;
    let width = area.width.saturating_sub(2);
    let cols = ((width + GAP) / (TILE_MIN + GAP)).max(1);
    let tile = width.saturating_sub(GAP * (cols - 1)) / cols;
    let cover_rows = cover::rows_for(tile);
    let tall = cover_rows + UNDER;
    if tile < 4 || area.height < tall {
        return false;
    }
    let (cols, visible) = (cols as usize, (area.height / tall) as usize);
    browser.grid_cols = cols;
    browser.grid_rows = visible;
    let row = browser.cursor / cols;
    if row < browser.grid_top {
        browser.grid_top = row;
    } else if row >= browser.grid_top + visible {
        browser.grid_top = row + 1 - visible;
    }

    let recent = browser.showing.is_recent();
    let first = browser.grid_top * cols;
    for (n, entry) in browser
        .rows
        .iter()
        .enumerate()
        .skip(first)
        .take(visible * cols)
    {
        let at = n - first;
        let x = left + (at % cols) as u16 * (tile + GAP);
        let y = area.y + (at / cols) as u16 * tall;
        let picture = Rect::new(x, y, tile, cover_rows);
        draw_tile_cover(frame, picture, entry);

        let selected = n == browser.cursor;
        let (strong, quiet, _) = row_styles(selected, false);
        let under = match entry.days_since_added().filter(|_| recent) {
            Some(days) => format!("{} · {}", age(days), entry.subtitle()),
            None => entry.subtitle(),
        };
        let text = tile.saturating_sub(1) as usize;
        let lines = vec![
            Line::from(vec![
                cursor(selected),
                Span::styled(fit(entry.title(), text), strong),
            ]),
            Line::from(vec![Span::raw(" "), Span::styled(fit(&under, text), quiet)]),
        ];
        let words = Rect::new(x.saturating_sub(1), y + cover_rows, tile + 1, 2);
        frame.render_widget(Paragraph::new(lines), words);
    }
    true
}

/// The cover, or while it is coming (or if there is none) a flat panel with
/// the title's first letter, so a tile is never a hole.
fn draw_tile_cover(frame: &mut Frame, at: Rect, entry: &Entry) {
    match art::path(entry.artwork()) {
        Some(path) if cover::graphics() => cover::want_tile(&path, at.x, at.y, at.width, at.height),
        Some(path) => {
            let cells = cover::lines(Some(&path), at.width);
            if !cells.is_empty() {
                return frame.render_widget(Paragraph::new(cells), at);
            }
            placeholder(frame, at, entry);
        }
        None => placeholder(frame, at, entry),
    }
}

fn placeholder(frame: &mut Frame, at: Rect, entry: &Entry) {
    let initial: String = entry.title().chars().take(1).collect();
    let mut lines = vec![Line::default(); (at.height / 2) as usize];
    lines.push(Line::from(Span::styled(initial, Style::from(DIM()))).centered());
    frame.render_widget(Paragraph::new(lines).style(Style::new().bg(SURFACE())), at);
}

/// When something was added, as few characters as say it.
fn age(days: i64) -> String {
    match days {
        ..=0 => "today".into(),
        1 => "yesterday".into(),
        2..=13 => format!("{days}d ago"),
        14..=59 => format!("{}w ago", days / 7),
        60..=729 => format!("{}mo ago", days / 30),
        _ => format!("{}y ago", days / 365),
    }
}

/// `recent` swaps the `›` at a row's end for when it was added: on that
/// list, when is the reason the row is there.
fn row(entry: &Entry, selected: bool, recent: bool, width: usize) -> Line<'static> {
    let (strong, quiet, faint) = row_styles(selected, false);
    let mut spans = vec![cursor(selected)];

    if let Entry::Song(t) = entry {
        // A song is a record with fields, so it is drawn as one: columns that
        // line up down the page, the time flush right.
        let time = format!("{:>6}", clock(t.duration_ms));
        let cols = split(width.saturating_sub(1 + TIME), &[5, 3, 3]);
        spans.push(Span::styled(fit(&format!(" {}", t.title), cols[0]), strong));
        spans.push(Span::styled(fit(&t.artist, cols[1]), quiet));
        spans.push(Span::styled(fit(&t.album, cols[2]), faint));
        spans.push(Span::styled(format!("{time} "), faint));
    } else {
        // Everything else opens a page, and says so at the far end.
        let end = match entry.days_since_added().filter(|_| recent) {
            Some(days) => format!("{:>10} ", age(days)),
            None => " › ".to_string(),
        };
        let cols = split(width.saturating_sub(end.chars().count()), &[5, 6]);
        spans.push(Span::styled(
            fit(&format!(" {}", entry.title()), cols[0]),
            strong,
        ));
        spans.push(Span::styled(fit(&entry.subtitle(), cols[1]), quiet));
        spans.push(Span::styled(end, faint));
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use slipmat_core::music::types::{Track, TrackId};

    fn song(id: Option<&str>) -> Entry {
        Entry::Song(Track {
            date_added: String::new(),
            year: String::new(),
            favorite: false,
            in_library: true,
            popular: false,
            library_id: None,
            id: TrackId(String::from("l.1")),
            catalog_id: id.map(String::from),
            title: "A Song".into(),
            artist: "Someone".into(),
            album: "An Album".into(),
            duration_ms: 180_000,
            track_number: 1,
            artwork: None,
        })
    }

    #[test]
    fn unplayable_rows_do_not_shift_the_starting_track() {
        // The trap: Apple returns rows it will not stream, the daemon drops
        // them, and an index counted over the *drawn* list then opens on the
        // wrong song — further wrong the more of them there are.
        let mut b = Browser::default();
        b.replace(
            vec![song(None), song(Some("c1")), song(None), song(Some("c2"))],
            4,
        );
        b.cursor = 3;
        let (ids, index) = b.queue_from_here();
        assert_eq!(ids, vec!["c1", "c2"]);
        assert_eq!(index, 1, "counted rows the daemon is about to discard");
    }

    #[test]
    fn an_empty_catalog_invites_a_search_rather_than_reporting_none() {
        // The two states look identical — an empty pane — and mean opposite
        // things. "Nothing matches" over a catalog nobody has queried yet is a
        // lie about Apple's library.
        let mut b = Browser {
            showing: Showing::Catalog { searching: false },
            ..Default::default()
        };
        assert!(b.filter().is_empty());
        assert!(b.showing.is_catalog());

        *b.filter_mut() = "odesza".into();
        assert!(b.showing.is_catalog(), "still the catalog once asked");
    }

    #[test]
    fn ages_read_short() {
        assert_eq!(age(0), "today");
        assert_eq!(age(1), "yesterday");
        assert_eq!(age(5), "5d ago");
        assert_eq!(age(21), "3w ago");
        assert_eq!(age(400), "13mo ago");
    }

    #[test]
    fn a_shorter_list_cannot_strand_the_cursor() {
        let mut b = Browser::default();
        b.replace((0..10).map(|_| song(Some("c"))).collect(), 10);
        b.cursor = 9;
        b.replace(vec![song(Some("c"))], 1);
        assert_eq!(b.cursor, 0);
    }

    #[test]
    fn the_cursor_stays_on_screen() {
        let mut b = Browser::default();
        b.replace((0..200).map(|_| song(Some("c"))).collect(), 200);
        for target in [0usize, 120, 199, 7] {
            b.cursor = target;
            b.scroll(12);
            assert!((b.offset..b.offset + 12).contains(&b.cursor), "{target}");
        }
    }

    #[test]
    fn signed_out_clears_account_rows_and_keeps_browser_choices() {
        let mut b = Browser {
            view: View::Albums,
            kinds: CatalogFilter::Artists,
            sorts: [
                (SortBy::Title, false),
                (SortBy::Year, true),
                (SortBy::Title, false),
                (SortBy::Title, false),
            ],
            ..Default::default()
        };
        *b.filter_mut() = "old album".into();
        b.showing = Showing::Catalog { searching: true };
        *b.filter_mut() = "old catalog search".into();
        b.rows = vec![song(Some("old"))];
        b.found = b.rows.clone();
        b.cursor = 1;
        b.typing = true;
        b.more = true;
        b.paging = true;
        b.opened_from = Origin::Catalog;
        b.total = 1;
        b.offset = 1;

        b.clear_account_state();

        assert_eq!(b.view, View::Albums);
        assert_eq!(b.kinds, CatalogFilter::Artists);
        assert_eq!(b.sorts[1], (SortBy::Year, true));
        assert!(matches!(b.showing, Showing::Library));
        assert!(b.rows.is_empty());
        assert!(b.found.is_empty());
        assert!(b.filters.iter().all(String::is_empty));
        assert_eq!(b.cursor, 0);
        assert!(!b.typing);
        assert!(!b.more);
        assert!(!b.paging);
        assert_eq!(b.opened_from, Origin::Library);
        assert_eq!(b.total, 0);
        assert_eq!(b.offset, 0);
    }

    fn album(n: usize) -> Entry {
        Entry::Album(slipmat_core::music::types::Album {
            id: format!("l.{n}"),
            date_added: String::new(),
            name: format!("Album {n}"),
            artist: String::new(),
            artwork: None,
            year: String::new(),
            track_count: 1,
            library: true,
        })
    }

    #[test]
    fn a_page_opened_from_a_page_goes_back_to_it_then_to_the_list() {
        let page = |title: &str, loading| Showing::Page {
            title: title.into(),
            subtitle: String::new(),
            loading,
        };
        let mut b = Browser {
            showing: Showing::Catalog { searching: false },
            ..Default::default()
        };
        b.leave_for_page();
        b.showing = page("Artist", false);
        b.replace((0..5).map(album).collect(), 5);
        b.cursor = 3;

        b.leave_for_page();
        b.showing = page("Album", true);
        b.rows.clear();
        assert!(b.awaiting_page());

        assert!(b.page_back());
        assert!(matches!(&b.showing, Showing::Page { title, .. } if title == "Artist"));
        assert_eq!((b.rows.len(), b.cursor), (5, 3), "as it was left");
        assert!(!b.awaiting_page(), "the album's late answer is not wanted");
        assert!(!b.page_back(), "the artist was the first page");
        assert_eq!(b.opened_from, Origin::Catalog);
    }

    #[test]
    fn a_grid_moves_a_row_of_tiles_at_a_time_and_reaches_the_short_last_row() {
        let mut b = Browser {
            grid: true,
            grid_cols: 4,
            grid_rows: 2,
            ..Default::default()
        };
        b.replace((0..10).map(album).collect(), 10);
        b.move_rows(1);
        assert_eq!(b.cursor, 4);
        b.move_rows(1);
        assert_eq!(b.cursor, 8);
        b.cursor = 7;
        b.move_rows(1);
        assert_eq!(b.cursor, 9, "the last row is shorter, and still reachable");
        b.cursor = 2;
        b.move_rows(-1);
        assert_eq!(b.cursor, 0);
    }

    #[test]
    fn songs_stay_a_list_whatever_the_choice() {
        let mut b = Browser {
            grid: true,
            ..Default::default()
        };
        b.replace(vec![album(1), song(Some("c"))], 2);
        assert!(!b.gridded());
        b.replace(vec![album(1), album(2)], 2);
        assert!(b.gridded());
    }
}

/// Whether the library is drawn as covers, kept beside the GTK client's
/// settings. A file that is missing or unreadable is the list.
pub mod layout {
    use std::path::PathBuf;

    fn file() -> Option<PathBuf> {
        Some(slipmat_core::paths::config_dir()?.join("climat.ini"))
    }

    pub fn load() -> bool {
        file()
            .and_then(|f| std::fs::read_to_string(f).ok())
            .is_some_and(|text| text.lines().any(|l| l.trim() == "layout=grid"))
    }

    pub fn save(grid: bool) {
        let Some(file) = file() else { return };
        let text = format!("layout={}\n", if grid { "grid" } else { "list" });
        let _ = slipmat_core::artwork::write_atomically(&file, text.as_bytes());
    }
}
