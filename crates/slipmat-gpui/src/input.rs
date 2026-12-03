// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The search field.
//!
//! gpui ships no text field, so this is one, cut down to what a search box
//! needs: text goes in at the end, backspace takes the last character, a
//! paste goes in at the end too, Enter submits, Escape gives up. No
//! selection and no mouse caret.
//!
//! **What it cannot skip is the input method.** Typed keys do not arrive as
//! characters for Chinese or Japanese: the IME composes a run of "marked" text
//! and replaces it when the word is chosen, and it asks where on screen the
//! text is so it can put its candidate window there. That is the
//! `EntityInputHandler` below — without it nobody could search for 米津玄師.

use std::ops::Range;

use gpui::{
    App, Bounds, Context, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, Focusable, GlobalElementId, InspectorElementId, InteractiveElement,
    IntoElement, LayoutId, ParentElement, Pixels, Render, ShapedLine, SharedString, Style, Styled,
    TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, px, relative, size,
};

use crate::theme::{FONT, accent, dim, hsla, rule, surface};

actions!(search_input, [Erase, Submit, Cancel, Paste]);

pub enum SearchEvent {
    /// The text changed; a library filter follows every keystroke.
    Changed(String),
    /// Enter: what a catalog search waits for, since each one goes to Apple.
    Submitted(String),
    /// Escape: the field was cleared and let go of.
    Cancelled,
}

pub struct SearchInput {
    focus: FocusHandle,
    text: String,
    placeholder: SharedString,
    /// The IME's composition in progress, as a byte range of `text`.
    marked: Option<Range<usize>>,
    last_line: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
}

impl EventEmitter<SearchEvent> for SearchInput {}

impl Focusable for SearchInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SearchInput {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            focus: cx.focus_handle(),
            text: String::new(),
            placeholder: "Search library or Apple Music".into(),
            marked: None,
            last_line: None,
            last_bounds: None,
        }
    }

    pub fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = text.into();
    }

    /// Put `text` in the field without announcing it: for the window
    /// changing place, which says for itself what the field now holds.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.text = text.to_owned();
        self.marked = None;
        cx.notify();
    }

    /// Empty the field without announcing it: for the window changing place,
    /// which clears whatever the text was narrowing on its own.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.text.clear();
        self.marked = None;
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(SearchEvent::Changed(self.text.clone()));
        cx.notify();
    }

    fn erase(&mut self, _: &Erase, _: &mut Window, cx: &mut Context<Self>) {
        if self.text.pop().is_some() {
            self.changed(cx);
        }
    }

    /// The clipboard's first line, at the end: a newline in it is not a
    /// request to search, and a field one line tall cannot show a second.
    fn paste(&mut self, _: &Paste, _: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        let line: String = text
            .split(['\n', '\r'])
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or_default()
            .chars()
            .filter(|c| !c.is_control())
            .collect();
        if line.is_empty() {
            return;
        }
        self.marked = None;
        self.text.push_str(&line);
        self.changed(cx);
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SearchEvent::Submitted(self.text.clone()));
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
        cx.emit(SearchEvent::Changed(String::new()));
        cx.emit(SearchEvent::Cancelled);
        window.blur();
    }

    fn to_utf16(&self, offset: usize) -> usize {
        utf16_at(&self.text, offset)
    }

    fn byte_at(&self, offset: usize) -> usize {
        byte_at(&self.text, offset)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.byte_at(range.start)..self.byte_at(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    /// What an IME edit replaces: the range it names, else its composition,
    /// else the end of the text — the only place the caret ever is.
    fn target(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or(self.text.len()..self.text.len())
    }

    fn splice(&mut self, range: Range<usize>, new: &str) {
        let start = range.start.min(self.text.len());
        let end = range.end.clamp(start, self.text.len());
        self.text.replace_range(start..end, new);
    }
}

/// The IME counts in UTF-16 units, Rust strings in bytes: `米` is one unit
/// and three bytes, and an emoji is two units and four.
fn utf16_at(text: &str, byte: usize) -> usize {
    text.char_indices()
        .take_while(|(i, _)| *i < byte)
        .map(|(_, c)| c.len_utf16())
        .sum()
}

fn byte_at(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (byte, c) in text.char_indices() {
        if units >= utf16 {
            return byte;
        }
        units += c.len_utf16();
    }
    text.len()
}

impl EntityInputHandler for SearchInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        self.text.get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self.to_utf16(self.text.len());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.target(range_utf16);
        self.splice(range, new_text);
        self.marked = None;
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A composition is not a search yet: it is drawn, not announced.
        let range = self.target(range_utf16);
        self.splice(range.clone(), new_text);
        self.marked = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_line.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(bounds.left() + line.x_for_index(range.start), bounds.top()),
            point(bounds.left() + line.x_for_index(range.end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        let line = self.last_line.as_ref()?;
        let index = line.index_for_x(local.x)?;
        Some(self.to_utf16(index))
    }
}

impl Render for SearchInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        div()
            .id("search")
            .key_context("SearchInput")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::erase))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cancel))
            .w_full()
            .h(px(36.))
            .px_2p5()
            .gap_2()
            .flex()
            .items_center()
            .bg(surface())
            .border_1()
            .border_color(if focused { accent() } else { rule() })
            .font_family(FONT)
            .cursor_text()
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, window, _| window.focus(&this.focus)),
            )
            .child(crate::icons::icon(
                crate::icons::Icon::Search,
                13.,
                crate::theme::muted(),
            ))
            .child(Field { input: cx.entity() })
    }
}

/// The text itself, laid out by hand so the caret and the IME's composition
/// can be placed exactly.
struct Field {
    input: Entity<SearchInput>,
}

impl IntoElement for Field {
    type Element = Self;
    fn into_element(self) -> Self {
        self
    }
}

impl Element for Field {
    type RequestLayoutState = ();
    type PrepaintState = Option<ShapedLine>;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Option<ShapedLine> {
        let input = self.input.read(cx);
        let style = window.text_style();
        let (shown, colour) = if input.text.is_empty() {
            (input.placeholder.clone(), hsla(dim()))
        } else {
            (SharedString::from(input.text.clone()), style.color)
        };
        let run = TextRun {
            len: shown.len(),
            font: style.font(),
            color: colour,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        // The composition is underlined, as every IME expects to see it.
        let runs = match input.marked.clone().filter(|_| !input.text.is_empty()) {
            Some(marked) => [
                (0..marked.start, None),
                (
                    marked.clone(),
                    Some(UnderlineStyle {
                        color: Some(colour),
                        thickness: px(1.),
                        wavy: false,
                    }),
                ),
                (marked.end..shown.len(), None),
            ]
            .into_iter()
            .filter(|(r, _)| !r.is_empty())
            .map(|(r, underline)| TextRun {
                len: r.len(),
                underline,
                ..run.clone()
            })
            .collect(),
            None => vec![run],
        };
        let size = style.font_size.to_pixels(window.rem_size());
        Some(window.text_system().shape_line(shown, size, &runs, None))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        line: &mut Option<ShapedLine>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        let Some(line) = line.take() else {
            return;
        };
        let empty = self.input.read(cx).text.is_empty();
        let _ = line.paint(bounds.origin, window.line_height(), window, cx);
        if focus.is_focused(window) {
            let x = if empty { px(0.) } else { line.width };
            window.paint_quad(fill(
                Bounds::new(
                    point(bounds.left() + x, bounds.top()),
                    size(px(2.), bounds.size.height),
                ),
                accent(),
            ));
        }
        self.input.update(cx, |input, _| {
            input.last_line = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_survive_the_trip_between_utf16_and_bytes() {
        let text = "米津a🎵b";
        // 米 3 bytes/1 unit, 津 3/1, a 1/1, 🎵 4/2, b 1/1.
        assert_eq!(utf16_at(text, 6), 2);
        assert_eq!(utf16_at(text, 7), 3);
        assert_eq!(utf16_at(text, 11), 5);
        assert_eq!(byte_at(text, 3), 7);
        assert_eq!(byte_at(text, 5), 11);
        assert_eq!(byte_at(text, 99), text.len());
        for byte in [0, 3, 6, 7, 11, 12] {
            assert_eq!(byte_at(text, utf16_at(text, byte)), byte);
        }
    }
}
