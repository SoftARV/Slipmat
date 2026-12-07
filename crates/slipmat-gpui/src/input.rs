// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The search field.
//!
//! gpui ships no text field, so this is one: a caret and a selection moved
//! by keys or the mouse, word-wise with Ctrl, cut, copy, paste and undo, and
//! the line scrolled sideways to keep the caret in sight. Enter submits,
//! Escape gives up. The editing itself is `edit::Editor`; this is the
//! keys, the mouse, the input method and the drawing.
//!
//! **What it cannot skip is the input method.** Typed keys do not arrive as
//! characters for Chinese or Japanese: the IME composes a run of "marked" text
//! and replaces it when the word is chosen, and it asks where on screen the
//! text is so it can put its candidate window there. That is the
//! `EntityInputHandler` below — without it nobody could search for 米津玄師.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId,
    InspectorElementId, InteractiveElement, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Render, ShapedLine, SharedString, Style, Styled,
    TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point, px, relative, size,
};

use crate::edit::Editor;
use crate::theme::{FONT, accent, dim, hsla, rule, surface};

actions!(
    search_input,
    [
        Erase,
        Delete,
        EraseWord,
        DeleteWord,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        Home,
        End,
        SelectHome,
        SelectEnd,
        SelectAll,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        Submit,
        Cancel,
    ]
);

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
    editor: Editor,
    placeholder: SharedString,
    /// The IME's composition in progress, as a byte range of `text`.
    marked: Option<Range<usize>>,
    last_line: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    /// How far the line is drawn shifted left, so a caret past the field's
    /// right edge stays in sight.
    scroll: Pixels,
    /// The left button went down in the field and has not come up: moving
    /// the mouse drags the selection.
    dragging: bool,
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
            editor: Editor::default(),
            placeholder: "Search library or Apple Music".into(),
            marked: None,
            last_line: None,
            last_bounds: None,
            scroll: px(0.),
            dragging: false,
        }
    }

    pub fn text(&self) -> &str {
        self.editor.text()
    }

    pub fn set_placeholder(&mut self, text: impl Into<SharedString>) {
        self.placeholder = text.into();
    }

    /// Put `text` in the field without announcing it: for the window
    /// changing place, which says for itself what the field now holds.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.set(text);
        self.marked = None;
        cx.notify();
    }

    /// Empty the field without announcing it: for the window changing place,
    /// which clears whatever the text was narrowing on its own.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.editor.set("");
        self.marked = None;
        cx.notify();
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        cx.emit(SearchEvent::Changed(self.editor.text().to_owned()));
        cx.notify();
    }

    /// Run an edit, and announce the text if it changed.
    fn edit(&mut self, cx: &mut Context<Self>, act: impl FnOnce(&mut Editor)) {
        let before = self.editor.text().to_owned();
        self.marked = None;
        act(&mut self.editor);
        if before != self.editor.text() {
            self.changed(cx);
        } else {
            cx.notify();
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.editor.selected();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected.to_owned()));
        }
    }

    fn cut(&mut self, _: &Cut, _: &mut Window, cx: &mut Context<Self>) {
        let selected = self.editor.selected().to_owned();
        if !selected.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(selected));
            self.edit(cx, |e| {
                e.delete(false, false);
            });
        }
    }

    /// The clipboard's first line, at the caret: a newline in it is not a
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
        if !line.is_empty() {
            self.edit(cx, |e| e.insert(&line));
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(SearchEvent::Submitted(self.editor.text().to_owned()));
    }

    fn cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        self.clear(cx);
        cx.emit(SearchEvent::Changed(String::new()));
        cx.emit(SearchEvent::Cancelled);
        window.blur();
    }

    /// The text offset under a point in the window, for the mouse.
    fn index_at(&self, position: gpui::Point<Pixels>) -> Option<usize> {
        let bounds = self.last_bounds?;
        let line = self.last_line.as_ref()?;
        if self.editor.text().is_empty() {
            return Some(0);
        }
        Some(line.closest_index_for_x(position.x - bounds.left() + self.scroll))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus);
        let Some(at) = self.index_at(event.position) else {
            return;
        };
        match event.click_count {
            2 => self.editor.select_word_at(at),
            n if n >= 3 => self.editor.select_all(),
            _ => self.editor.move_to(at, event.modifiers.shift),
        }
        self.dragging = event.click_count == 1;
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging || event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if let Some(at) = self.index_at(event.position) {
            self.editor.move_to(at, true);
            cx.notify();
        }
    }

    fn to_utf16(&self, offset: usize) -> usize {
        utf16_at(self.editor.text(), offset)
    }

    fn byte_at(&self, offset: usize) -> usize {
        byte_at(self.editor.text(), offset)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.byte_at(range.start)..self.byte_at(range.end)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.to_utf16(range.start)..self.to_utf16(range.end)
    }

    /// What an IME edit replaces: the range it names, else its composition,
    /// else the selection, which is the caret when nothing is selected.
    fn target(&self, range_utf16: Option<Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|r| self.range_from_utf16(&r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.editor.selection())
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
        self.editor.text().get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.editor.selection()),
            reversed: self.editor.reversed(),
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
        match self.marked.take() {
            // The word an input method composed, chosen: the composition was
            // already remembered for undo when it began.
            Some(_) => {
                self.editor.splice(range, new_text);
            }
            None if range == self.editor.selection() => self.editor.insert(new_text),
            None => self.editor.replace(range, new_text),
        }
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
        if self.marked.is_none() {
            self.editor.checkpoint();
        }
        let placed = self.editor.splice(range, new_text);
        self.marked = (!new_text.is_empty()).then_some(placed);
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
        let left = bounds.left() - self.scroll;
        Some(Bounds::from_corners(
            point(left + line.x_for_index(range.start), bounds.top()),
            point(left + line.x_for_index(range.end), bounds.bottom()),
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
        let index = line.index_for_x(local.x + self.scroll)?;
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
            .on_action(cx.listener(|this, _: &Erase, _, cx| {
                this.edit(cx, |e| {
                    e.delete(false, false);
                })
            }))
            .on_action(cx.listener(|this, _: &Delete, _, cx| {
                this.edit(cx, |e| {
                    e.delete(true, false);
                })
            }))
            .on_action(cx.listener(|this, _: &EraseWord, _, cx| {
                this.edit(cx, |e| {
                    e.delete(false, true);
                })
            }))
            .on_action(cx.listener(|this, _: &DeleteWord, _, cx| {
                this.edit(cx, |e| {
                    e.delete(true, true);
                })
            }))
            .on_action(cx.listener(|this, _: &Left, _, cx| this.edit(cx, |e| e.step(false, false))))
            .on_action(cx.listener(|this, _: &Right, _, cx| this.edit(cx, |e| e.step(true, false))))
            .on_action(
                cx.listener(|this, _: &SelectLeft, _, cx| this.edit(cx, |e| e.step(false, true))),
            )
            .on_action(
                cx.listener(|this, _: &SelectRight, _, cx| this.edit(cx, |e| e.step(true, true))),
            )
            .on_action(
                cx.listener(|this, _: &WordLeft, _, cx| this.edit(cx, |e| e.word(false, false))),
            )
            .on_action(
                cx.listener(|this, _: &WordRight, _, cx| this.edit(cx, |e| e.word(true, false))),
            )
            .on_action(
                cx.listener(|this, _: &SelectWordLeft, _, cx| {
                    this.edit(cx, |e| e.word(false, true))
                }),
            )
            .on_action(
                cx.listener(|this, _: &SelectWordRight, _, cx| {
                    this.edit(cx, |e| e.word(true, true))
                }),
            )
            .on_action(cx.listener(|this, _: &Home, _, cx| this.edit(cx, |e| e.edge(false, false))))
            .on_action(cx.listener(|this, _: &End, _, cx| this.edit(cx, |e| e.edge(true, false))))
            .on_action(
                cx.listener(|this, _: &SelectHome, _, cx| this.edit(cx, |e| e.edge(false, true))),
            )
            .on_action(
                cx.listener(|this, _: &SelectEnd, _, cx| this.edit(cx, |e| e.edge(true, true))),
            )
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.edit(cx, Editor::select_all)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| {
                this.edit(cx, |e| {
                    e.undo();
                })
            }))
            .on_action(cx.listener(|this, _: &Redo, _, cx| {
                this.edit(cx, |e| {
                    e.redo();
                })
            }))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::submit))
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
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_move(cx.listener(Self::mouse_move))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragging = false),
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
        let (shown, colour) = if input.editor.text().is_empty() {
            (input.placeholder.clone(), hsla(dim()))
        } else {
            (
                SharedString::from(input.editor.text().to_owned()),
                style.color,
            )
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
        let runs = match input
            .marked
            .clone()
            .filter(|_| !input.editor.text().is_empty())
        {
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
        let (empty, selection, cursor, scroll) = {
            let input = self.input.read(cx);
            let e = &input.editor;
            (e.text().is_empty(), e.selection(), e.cursor(), input.scroll)
        };
        let scroll = if empty {
            px(0.)
        } else {
            follow_caret(
                scroll,
                line.x_for_index(cursor),
                line.width,
                bounds.size.width,
            )
        };
        let left = bounds.left() - scroll;
        let focused = focus.is_focused(window);
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused && !selection.is_empty() {
                let from = left + line.x_for_index(selection.start);
                let to = left + line.x_for_index(selection.end);
                let mut tint = hsla(accent());
                tint.a = 0.35;
                window.paint_quad(fill(
                    Bounds::from_corners(point(from, bounds.top()), point(to, bounds.bottom())),
                    tint,
                ));
            }
            let _ = line.paint(point(left, bounds.top()), window.line_height(), window, cx);
            if focused {
                let x = if empty {
                    px(0.)
                } else {
                    line.x_for_index(cursor)
                };
                window.paint_quad(fill(
                    Bounds::new(
                        point(left + x, bounds.top()),
                        size(px(2.), bounds.size.height),
                    ),
                    accent(),
                ));
            }
        });
        self.input.update(cx, |input, _| {
            input.last_line = Some(line);
            input.last_bounds = Some(bounds);
            input.scroll = scroll;
        });
    }
}

/// How far to shift the line so the caret at `caret` shows in a field
/// `width` wide: only as far as it takes, and never past the text's end.
fn follow_caret(scroll: Pixels, caret: Pixels, text: Pixels, width: Pixels) -> Pixels {
    let room = (width - px(2.)).max(px(0.));
    let scroll = if caret - scroll > room {
        caret - room
    } else if caret < scroll {
        caret
    } else {
        scroll
    };
    scroll.min((text - room).max(px(0.))).max(px(0.))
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
