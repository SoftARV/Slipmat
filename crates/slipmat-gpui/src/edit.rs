// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! One line of editable text: the caret, a selection, moving by character
//! or word, deleting, and undo. Nothing here draws or knows about gpui, so
//! the rules a text field is judged by can be tested on their own.
//!
//! Offsets are bytes into the text, always on a character boundary. A
//! selection is a range with the caret at one end of it; `reversed` says the
//! caret is at the start, which is where Shift+Left leaves it.

use std::ops::Range;

/// Undo steps kept. A search box is a few words; this is far more.
const UNDO_DEPTH: usize = 100;

#[derive(Clone, Default, PartialEq, Debug)]
struct Snapshot {
    text: String,
    selection: Range<usize>,
}

#[derive(Default)]
pub struct Editor {
    text: String,
    selection: Range<usize>,
    reversed: bool,
    undo: Vec<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit was a character typed at a caret, so the next one joins
    /// its undo step: undo takes back a word, not a letter.
    typing: bool,
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selection(&self) -> Range<usize> {
        self.selection.clone()
    }

    pub fn reversed(&self) -> bool {
        self.reversed
    }

    pub fn cursor(&self) -> usize {
        if self.reversed {
            self.selection.start
        } else {
            self.selection.end
        }
    }

    pub fn selected(&self) -> &str {
        &self.text[self.selection.clone()]
    }

    /// Replace everything, caret at the end, with no history: for text put in
    /// from outside, which nobody typed and nobody would undo.
    pub fn set(&mut self, text: &str) {
        self.text = text.to_owned();
        self.selection = self.text.len()..self.text.len();
        self.reversed = false;
        self.undo.clear();
        self.redo.clear();
        self.typing = false;
    }

    /// Put the caret at `at`, or with `extend` move the caret end of the
    /// selection there and leave the other end where it was.
    pub fn move_to(&mut self, at: usize, extend: bool) {
        let at = self.boundary(at);
        self.typing = false;
        if !extend {
            self.selection = at..at;
            self.reversed = false;
            return;
        }
        let anchor = if self.reversed {
            self.selection.end
        } else {
            self.selection.start
        };
        self.reversed = at < anchor;
        self.selection = at.min(anchor)..at.max(anchor);
    }

    /// Left or right one character. Without Shift, a selection collapses to
    /// the side the arrow points rather than moving past it.
    pub fn step(&mut self, forward: bool, extend: bool) {
        if !extend && !self.selection.is_empty() {
            let to = if forward {
                self.selection.end
            } else {
                self.selection.start
            };
            return self.move_to(to, false);
        }
        let at = if forward {
            next_char(&self.text, self.cursor())
        } else {
            prev_char(&self.text, self.cursor())
        };
        self.move_to(at, extend);
    }

    pub fn word(&mut self, forward: bool, extend: bool) {
        let at = if forward {
            next_word(&self.text, self.cursor())
        } else {
            prev_word(&self.text, self.cursor())
        };
        self.move_to(at, extend);
    }

    pub fn edge(&mut self, end: bool, extend: bool) {
        self.move_to(if end { self.text.len() } else { 0 }, extend);
    }

    pub fn select_all(&mut self) {
        self.typing = false;
        self.selection = 0..self.text.len();
        self.reversed = false;
    }

    /// The run of letters, spaces or punctuation under `at`, as a
    /// double-click picks it.
    pub fn select_word_at(&mut self, at: usize) {
        let at = self.boundary(at);
        let under = self.text[at..]
            .chars()
            .next()
            .or_else(|| self.text[..at].chars().next_back());
        let Some(k) = under.map(kind) else {
            return;
        };
        let start = self.text[..at]
            .char_indices()
            .rev()
            .take_while(|(_, c)| kind(*c) == k)
            .last()
            .map_or(at, |(i, _)| i);
        let end = at + end_of(&self.text[at..], k);
        self.typing = false;
        self.selection = start..end;
        self.reversed = false;
    }

    /// Typing or pasting: what is selected goes, the text goes in its place,
    /// and the caret follows it.
    pub fn insert(&mut self, text: &str) {
        let joins = self.typing && self.selection.is_empty() && text.chars().count() == 1;
        if !joins {
            self.remember();
        }
        let at = self.selection.start;
        self.text.replace_range(self.selection.clone(), text);
        self.move_to(at + text.len(), false);
        self.typing = text.chars().count() == 1 && !text.chars().any(char::is_whitespace);
    }

    /// Replace `range` with `text` as one undo step, caret after it: what an
    /// input method's choice does.
    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        self.remember();
        self.splice(range, text);
    }

    /// Replace `range` with no undo step of its own: an input method's
    /// composition, rewritten on every key until a word is chosen. Call
    /// `checkpoint` before the first one so the whole composition undoes
    /// as one.
    pub fn splice(&mut self, range: Range<usize>, text: &str) -> Range<usize> {
        let start = self.boundary(range.start.min(self.text.len()));
        let end = self.boundary(range.end.clamp(start, self.text.len()));
        self.text.replace_range(start..end, text);
        self.move_to(start + text.len(), false);
        start..start + text.len()
    }

    pub fn checkpoint(&mut self) {
        self.remember();
    }

    /// Backspace, or Delete with `forward`. Takes the selection if there is
    /// one, else a character, else with `word` back to the word's edge.
    /// Whether anything went.
    pub fn delete(&mut self, forward: bool, word: bool) -> bool {
        if self.selection.is_empty() {
            let at = self.cursor();
            let to = match (forward, word) {
                (false, false) => prev_char(&self.text, at),
                (false, true) => prev_word(&self.text, at),
                (true, false) => next_char(&self.text, at),
                (true, true) => next_word(&self.text, at),
            };
            if to == at {
                return false;
            }
            self.selection = at.min(to)..at.max(to);
        }
        self.remember();
        let at = self.selection.start;
        self.text.replace_range(self.selection.clone(), "");
        self.move_to(at, false);
        true
    }

    pub fn undo(&mut self) -> bool {
        let Some(back) = self.undo.pop() else {
            return false;
        };
        self.redo.push(self.snapshot());
        self.restore(back);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(again) = self.redo.pop() else {
            return false;
        };
        self.undo.push(self.snapshot());
        self.restore(again);
        true
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            selection: self.selection.clone(),
        }
    }

    fn restore(&mut self, to: Snapshot) {
        self.text = to.text;
        self.selection = to.selection;
        self.reversed = false;
        self.typing = false;
    }

    fn remember(&mut self) {
        self.typing = false;
        self.redo.clear();
        if self.undo.last() == Some(&self.snapshot()) {
            return;
        }
        self.undo.push(self.snapshot());
        if self.undo.len() > UNDO_DEPTH {
            self.undo.remove(0);
        }
    }

    /// `at`, pulled back to the start of the character it falls in.
    fn boundary(&self, at: usize) -> usize {
        let mut at = at.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }
}

fn prev_char(text: &str, at: usize) -> usize {
    text[..at].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn next_char(text: &str, at: usize) -> usize {
    at + text[at..].chars().next().map_or(0, char::len_utf8)
}

/// Spaces, letters and digits, and everything else: a word is a run of one
/// kind, so `don't` stops at the apostrophe and `米津玄師` is one word.
fn kind(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if c.is_alphanumeric() || c == '_' {
        1
    } else {
        2
    }
}

/// Back over any spaces, then over the run before them.
fn prev_word(text: &str, at: usize) -> usize {
    let mut back = text[..at]
        .char_indices()
        .rev()
        .skip_while(|(_, c)| kind(*c) == 0)
        .peekable();
    let Some(&(_, first)) = back.peek() else {
        return 0;
    };
    back.take_while(|(_, c)| kind(*c) == kind(first))
        .last()
        .map_or(0, |(i, _)| i)
}

/// Over the run at the caret, then over any spaces after it.
fn next_word(text: &str, at: usize) -> usize {
    let rest = &text[at..];
    let run = match rest.chars().next().map(kind) {
        Some(k) if k != 0 => end_of(rest, k),
        _ => 0,
    };
    at + run + end_of(&rest[run..], 0)
}

/// Where the run of `k` that `text` starts with ends.
fn end_of(text: &str, k: u8) -> usize {
    text.char_indices()
        .find(|(_, c)| kind(*c) != k)
        .map_or(text.len(), |(i, _)| i)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut e = Editor::default();
        e.set(text);
        e
    }

    #[test]
    fn typing_goes_in_at_the_caret_not_the_end() {
        let mut e = editor("hello world");
        e.move_to(5, false);
        e.insert(",");
        assert_eq!(e.text(), "hello, world");
        assert_eq!(e.cursor(), 6);
    }

    #[test]
    fn typing_replaces_a_selection_and_select_all_takes_everything() {
        let mut e = editor("old words");
        e.select_all();
        assert_eq!(e.selected(), "old words");
        e.insert("n");
        assert_eq!(e.text(), "n");
    }

    #[test]
    fn shift_arrows_grow_and_shrink_a_selection_from_where_it_began() {
        let mut e = editor("abcdef");
        e.move_to(3, false);
        e.step(false, true);
        e.step(false, true);
        assert_eq!((e.selection(), e.reversed()), (1..3, true));
        e.step(true, true);
        e.step(true, true);
        e.step(true, true);
        assert_eq!((e.selection(), e.reversed()), (3..4, false));
    }

    #[test]
    fn an_arrow_without_shift_collapses_the_selection_to_its_side() {
        let mut e = editor("abcdef");
        e.move_to(1, false);
        e.move_to(4, true);
        e.step(false, false);
        assert_eq!(e.selection(), 1..1);
        e.move_to(4, true);
        e.step(true, false);
        assert_eq!(e.selection(), 4..4);
    }

    #[test]
    fn words_are_runs_of_one_kind_with_the_spaces_after_them() {
        let text = "don't  stop 米津玄師";
        assert_eq!(next_word(text, 0), 3);
        assert_eq!(next_word(text, 3), 4);
        assert_eq!(next_word(text, 4), 7);
        assert_eq!(next_word(text, 7), 12);
        assert_eq!(next_word(text, 12), text.len());
        assert_eq!(prev_word(text, text.len()), 12);
        assert_eq!(prev_word(text, 12), 7);
        assert_eq!(prev_word(text, 7), 4);
        assert_eq!(prev_word(text, 0), 0);
    }

    #[test]
    fn deleting_takes_a_character_a_word_or_the_selection() {
        let mut e = editor("one two three");
        assert!(e.delete(false, true));
        assert_eq!(e.text(), "one two ");
        assert!(e.delete(false, false));
        assert_eq!(e.text(), "one two");
        e.move_to(0, false);
        assert!(e.delete(true, true));
        assert_eq!(e.text(), "two");
        assert!(!e.delete(false, false), "nothing before the caret");
        e.move_to(1, false);
        e.move_to(3, true);
        assert!(e.delete(true, false));
        assert_eq!(e.text(), "t");
    }

    #[test]
    fn characters_move_whole_never_half_a_codepoint() {
        let mut e = editor("米🎵");
        e.step(false, false);
        assert_eq!(e.cursor(), 3);
        e.step(false, false);
        assert_eq!(e.cursor(), 0);
        e.move_to(4, false);
        assert_eq!(e.cursor(), 3, "inside the emoji pulls back to its start");
        assert!(e.delete(true, false));
        assert_eq!(e.text(), "米");
    }

    #[test]
    fn undo_takes_back_a_typed_word_at_once_and_redo_puts_it_back() {
        let mut e = editor("");
        for c in "hey".chars() {
            e.insert(&c.to_string());
        }
        e.insert(" ");
        for c in "you".chars() {
            e.insert(&c.to_string());
        }
        assert!(e.undo());
        assert_eq!(e.text(), "hey ", "a word goes with the space that ended it");
        assert!(e.undo());
        assert_eq!(e.text(), "");
        assert!(!e.undo());
        assert!(e.redo());
        assert_eq!(e.text(), "hey ");
        e.insert("!");
        assert!(!e.redo(), "a new edit drops what could be redone");
    }

    #[test]
    fn a_double_click_picks_the_word_under_it() {
        let mut e = editor("the quick fox");
        e.select_word_at(6);
        assert_eq!(e.selected(), "quick");
        e.select_word_at(4);
        assert_eq!(e.selected(), "quick");
        e.select_word_at(13);
        assert_eq!(e.selected(), "fox", "past the end is the last word");
    }
}
