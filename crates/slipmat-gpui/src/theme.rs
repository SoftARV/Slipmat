// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The palette. Flat and square, the same system as the terminal client:
//! regions are told apart by fill alone — the sidebar and the player one step
//! off the ground — and hierarchy is carried by weight and brightness. The
//! accent marks only what is current: the place, the row, the music.
//!
//! Nothing here blends. No gradients, no shadows, no radii: every surface is
//! one solid colour with square edges.
//!
//! **The background is a choice.** A few grounds, each a full set of
//! neutrals — a light one inverts the text, not just the fill — plus two that
//! follow something: the cover's colour, laid faintly into the ground, or a
//! picture of your own under a flat veil that keeps the text legible. gpui
//! draws on one thread, so the choice lives here and every region reads it.

use std::cell::Cell;

use gpui::{Hsla, Rgba, rgb};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    /// A warm near-black: the default.
    #[default]
    Ink,
    /// True black, for an OLED panel.
    Black,
    /// A cool blue-grey.
    Slate,
    /// Light: dark text on off-white.
    Paper,
    /// Ink, with the cover's colour laid faintly into it.
    Cover,
    /// A picture of your own, under a veil of ink.
    Image,
}

impl Background {
    pub const ALL: [Background; 6] = [
        Background::Ink,
        Background::Black,
        Background::Slate,
        Background::Paper,
        Background::Cover,
        Background::Image,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Background::Ink => "Ink",
            Background::Black => "Black",
            Background::Slate => "Slate",
            Background::Paper => "Paper",
            Background::Cover => "Cover",
            Background::Image => "Image",
        }
    }
}

#[derive(Clone, Copy)]
struct Neutrals {
    ground: u32,
    panel: u32,
    surface: u32,
    rule: u32,
    bright: u32,
    muted: u32,
    soft: u32,
    dim: u32,
}

const INK: Neutrals = Neutrals {
    ground: 0x141213,
    panel: 0x1c1a1b,
    surface: 0x2a2829,
    rule: 0x2c2a2b,
    bright: 0xf3f1f2,
    muted: 0xa29fa0,
    soft: 0x7b7879,
    dim: 0x5d5a5b,
};
const BLACK: Neutrals = Neutrals {
    ground: 0x000000,
    panel: 0x0b0b0b,
    surface: 0x1c1c1c,
    rule: 0x1f1f1f,
    ..INK
};
const SLATE: Neutrals = Neutrals {
    ground: 0x12161c,
    panel: 0x1a1f27,
    surface: 0x28303b,
    rule: 0x29303a,
    bright: 0xeef2f6,
    muted: 0x9aa4b0,
    soft: 0x74808d,
    dim: 0x56606c,
};
const PAPER: Neutrals = Neutrals {
    ground: 0xf4f3ef,
    panel: 0xebe9e3,
    surface: 0xdedbd3,
    rule: 0xd6d3cb,
    bright: 0x161616,
    muted: 0x55524d,
    soft: 0x7a766f,
    dim: 0x9a968e,
};

/// How much of the cover's colour goes into the ground, and into the panels.
const COVER_GROUND: f32 = 0.10;
const COVER_PANEL: f32 = 0.14;
/// How opaque the veil over a picture is, on the ground and on the panels.
const VEIL_GROUND: f32 = 0.80;
const VEIL_PANEL: f32 = 0.90;

/// Apple Music's red: the accent when the record gives none.
const RED: u32 = 0xff4a5e;

thread_local! {
    static BACKGROUND: Cell<Background> = const { Cell::new(Background::Ink) };
    static ACCENT: Cell<Rgba> = Cell::new(rgb(RED));
}

pub fn background() -> Background {
    BACKGROUND.with(Cell::get)
}

pub fn set_background(background: Background) {
    BACKGROUND.with(|b| b.set(background));
}

fn neutrals() -> Neutrals {
    match background() {
        Background::Black => BLACK,
        Background::Slate => SLATE,
        Background::Paper => PAPER,
        Background::Ink | Background::Cover | Background::Image => INK,
    }
}

fn with_alpha(mut c: Rgba, a: f32) -> Rgba {
    c.a = a;
    c
}

pub fn ground() -> Rgba {
    let base = rgb(neutrals().ground);
    match background() {
        Background::Cover => blend(base, accent(), COVER_GROUND),
        Background::Image => with_alpha(base, VEIL_GROUND),
        _ => base,
    }
}

/// The ground under everything, always opaque: what shows before a picture
/// loads, and what text on an accent block is set in.
pub fn base() -> Rgba {
    rgb(neutrals().ground)
}

/// The sidebar and the player.
pub fn panel() -> Rgba {
    let base = rgb(neutrals().panel);
    match background() {
        Background::Cover => blend(base, accent(), COVER_PANEL),
        Background::Image => with_alpha(base, VEIL_PANEL),
        _ => base,
    }
}
/// A selected row, a hovered button.
pub fn surface() -> Rgba {
    rgb(neutrals().surface)
}
/// The one-pixel rules between regions that share a fill.
pub fn rule() -> Rgba {
    rgb(neutrals().rule)
}
pub fn bright() -> Rgba {
    rgb(neutrals().bright)
}
pub fn muted() -> Rgba {
    rgb(neutrals().muted)
}
/// Between muted and dim: the lyric line that comes next.
pub fn soft() -> Rgba {
    rgb(neutrals().soft)
}
pub fn dim() -> Rgba {
    rgb(neutrals().dim)
}

/// The one colour that is not a neutral: taken from the cover that is
/// playing, or Apple Music's red when the cover has no colour to give.
pub fn accent() -> Rgba {
    ACCENT.with(Cell::get)
}

pub fn set_accent(colour: Option<[u8; 3]>) {
    let colour = colour.map_or(rgb(RED), |[r, g, b]| {
        rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b))
    });
    ACCENT.with(|a| a.set(colour));
}

/// The ground as bytes, for core to make the accent legible against: a
/// light ground wants a darker accent than a dark one.
pub fn ground_bytes() -> [u8; 3] {
    let g = neutrals().ground;
    [(g >> 16) as u8, (g >> 8) as u8, g as u8]
}

/// What a background's swatch is drawn in: its ground and its panel.
pub fn swatch(background: Background) -> (Rgba, Rgba) {
    let n = match background {
        Background::Black => BLACK,
        Background::Slate => SLATE,
        Background::Paper => PAPER,
        _ => INK,
    };
    match background {
        Background::Cover => (
            blend(rgb(n.ground), accent(), COVER_GROUND * 2.),
            blend(rgb(n.panel), accent(), COVER_PANEL * 2.),
        ),
        _ => (rgb(n.ground), rgb(n.panel)),
    }
}

/// Between two flat colours, `t` of the way from `from` to `to`: a colour
/// changing over a moment, or a tint mixed once into a fill. Never a fill
/// that holds two colours at once.
pub fn blend(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0., 1.);
    Rgba {
        r: from.r + (to.r - from.r) * t,
        g: from.g + (to.g - from.g) * t,
        b: from.b + (to.b - from.b) * t,
        a: from.a + (to.a - from.a) * t,
    }
}

pub fn hsla(c: Rgba) -> Hsla {
    c.into()
}

/// The interface face: one family for Latin, Chinese and kana alike.
///
/// **Not Inter with a fallback.** gpui's Linux text system takes whatever CJK
/// face the system offers for each character, and here that was Noto Sans
/// CJK *KR* — Korean glyph forms for every Chinese title, beside Latin in a
/// different family. A CJK family carries its own Latin, so one face sets a
/// mixed title without changing typeface halfway through it.
pub const FONT: &str = "Noto Sans CJK TC";

#[cfg(test)]
mod tests {
    use super::*;

    fn light(c: Rgba) -> f32 {
        0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b
    }

    #[test]
    fn every_background_keeps_its_text_on_the_far_side_of_its_ground() {
        // A light ground has to invert the text as well, or Paper would be
        // white type on off-white.
        for background in Background::ALL {
            set_background(background);
            let (ground, text) = (light(base()), light(bright()));
            assert!(
                (ground - text).abs() > 0.6,
                "{background:?}: ground {ground:.2} against text {text:.2}"
            );
        }
        set_background(Background::Ink);
    }

    #[test]
    fn the_picture_is_veiled_and_the_base_under_it_is_not() {
        set_background(Background::Image);
        assert!(ground().a < 1. && base().a == 1.);
        set_background(Background::Ink);
    }
}
