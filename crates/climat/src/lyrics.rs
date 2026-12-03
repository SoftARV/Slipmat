// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The lyrics pane: the words of what is playing, following the music.
//!
//! **The daemon fetches, this only follows.** Lyrics arrive once per track as
//! lines with start times; which line is current is worked out every frame
//! from the same extrapolated clock the seek bar uses, so the highlight moves
//! with the bar and never with a network round trip.
//!
//! Synced lyrics hold the current line in the middle of the column, with air
//! between lines so each reads as a line of song rather than a row of a list.
//! **A line lights whole, the moment it starts** — not word by word, which
//! read as busy rather than helpful. Brightness steps down with distance from
//! the current line, in three flat levels, never a ramp.
//!
//! Plain lyrics cannot follow anything, so they scroll by hand.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use slipmat_core::lyrics::Lyrics;

use crate::theme::{bright as BRIGHT, dim as DIM, muted as MUTED, soft as SOFT};

use slipmat_core::lyrics::GAP;

#[derive(Default)]
pub struct LyricsView {
    /// The track these are for, as the daemon named it.
    pub track_id: Option<String>,
    /// `None` while the daemon is still looking; empty when there are none.
    pub lyrics: Option<Lyrics>,
    /// First visual row on screen, for plain lyrics only.
    scroll: usize,
}

impl LyricsView {
    pub fn adopt(&mut self, track_id: Option<String>, lyrics: Option<Lyrics>) {
        if track_id != self.track_id {
            self.scroll = 0;
        }
        self.track_id = track_id;
        self.lyrics = lyrics;
    }

    /// Arrow keys: only plain lyrics move by hand. Synced ones belong to the
    /// music, and a hand-scroll would be overwritten by the next frame.
    pub fn scroll_by(&mut self, delta: isize) {
        if self.lyrics.as_ref().is_some_and(|l| !l.synced) {
            self.scroll = self.scroll.saturating_add_signed(delta);
        }
    }

    /// Where the words came from: lyrics are somebody's transcription, and
    /// which somebody is worth knowing.
    pub fn source(&self) -> String {
        match &self.lyrics {
            Some(l) if !l.lines.is_empty() && !l.synced => {
                format!("lyrics from {} · not timed", l.source)
            }
            Some(l) if !l.lines.is_empty() => format!("lyrics from {}", l.source),
            _ => String::new(),
        }
    }
}

/// What the pane is being asked to show lyrics for.
pub enum For {
    Nothing,
    /// A different track from the one these lyrics are for — the daemon has
    /// moved on and the new ones have not arrived yet.
    Another,
    /// The track playing, this far in.
    This(u64),
}

pub fn render(frame: &mut Frame, area: Rect, view: &mut LyricsView, state: For) {
    let say = |text: &str| {
        Paragraph::new(Line::from(Span::styled(
            text.to_string(),
            Style::from(DIM()),
        )))
    };
    let position_ms = match state {
        For::Nothing => return frame.render_widget(say("Nothing playing"), area),
        For::Another => return frame.render_widget(say("Looking for lyrics…"), area),
        For::This(ms) => ms,
    };
    let Some(lyrics) = &view.lyrics else {
        return frame.render_widget(say("Looking for lyrics…"), area);
    };
    if lyrics.lines.is_empty() {
        return frame.render_widget(say("No lyrics for this track"), area);
    }

    let width = (area.width as usize).max(8);
    let height = area.height as usize;
    // A blank row between lines when there is room for one: it is most of
    // what makes this read as lyrics rather than as a list.
    let airy = height >= 14;
    let current = lyrics.current(position_ms);

    let mut rows: Vec<Row> = Vec::new();
    for (i, line) in lyrics.lines.iter().enumerate() {
        if airy && i > 0 {
            rows.push(Row {
                line: None,
                text: String::new(),
            });
        }
        let text = if line.text.is_empty() {
            GAP
        } else {
            &line.text
        };
        for piece in wrap(text, width) {
            rows.push(Row {
                line: Some(i),
                text: piece,
            });
        }
    }

    // The current line — or the first, before the singing starts — sits with
    // its middle on the middle of the column; rows of air go above the first
    // line when it is near the top, so the anchor never rides up to the edge.
    let (top, lead) = if lyrics.synced {
        let anchor = current.unwrap_or(0);
        let first = rows
            .iter()
            .position(|r| r.line == Some(anchor))
            .unwrap_or(0);
        let span = rows.iter().filter(|r| r.line == Some(anchor)).count();
        let middle = first + span / 2;
        (
            middle.saturating_sub(height / 2),
            (height / 2).saturating_sub(middle),
        )
    } else {
        view.scroll = view.scroll.min(rows.len().saturating_sub(height));
        (view.scroll, 0)
    };

    let mut lines: Vec<Line> = vec![Line::default(); lead.min(height)];
    lines.extend(
        rows.iter()
            .skip(top)
            .take(height.saturating_sub(lead))
            .map(|row| draw_row(row, current, lyrics.synced)),
    );
    frame.render_widget(Paragraph::new(lines), area);
}

/// One screen row: a piece of a lyric line, or the air between two.
struct Row {
    line: Option<usize>,
    text: String,
}

fn draw_row(row: &Row, current: Option<usize>, synced: bool) -> Line<'static> {
    let Some(i) = row.line else {
        return Line::default();
    };
    let style = match current {
        Some(now) if i == now => Style::from(BRIGHT()).add_modifier(Modifier::BOLD),
        _ if !synced => Style::from(MUTED()),
        // Before the first line: the first is what comes next.
        None if i == 0 => Style::from(SOFT()),
        Some(now) if i == now + 1 => Style::from(SOFT()),
        _ => Style::from(DIM()),
    };
    Line::from(Span::styled(row.text.clone(), style))
}

/// Break `text` into rows no wider than `width`, at spaces where it can and
/// mid-word where a single word is wider than the row.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut rows = Vec::new();
    let mut row = String::new();
    for word in text.split_whitespace() {
        let mut word: String = word.to_string();
        while word.chars().count() > width {
            if !row.is_empty() {
                rows.push(std::mem::take(&mut row));
            }
            let head: String = word.chars().take(width).collect();
            word = word.chars().skip(width).collect();
            rows.push(head);
        }
        let needed = row.chars().count() + usize::from(!row.is_empty()) + word.chars().count();
        if needed > width && !row.is_empty() {
            rows.push(std::mem::take(&mut row));
        }
        if !row.is_empty() {
            row.push(' ');
        }
        row.push_str(&word);
    }
    if !row.is_empty() || rows.is_empty() {
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_wrap_at_spaces_and_never_exceed_the_width() {
        assert_eq!(wrap("one two three", 7), vec!["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4), vec![""]);
        for row in wrap("the quick brown fox jumps over the lazy dog", 9) {
            assert!(row.chars().count() <= 9, "{row:?}");
        }
    }

    #[test]
    fn a_new_track_starts_its_lyrics_at_the_top() {
        let mut view = LyricsView::default();
        view.adopt(Some("a".into()), None);
        view.scroll = 5;
        view.adopt(Some("b".into()), None);
        assert_eq!(view.scroll, 0);
    }
}
