// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The transport's icons, painted as flat shapes.
//!
//! **Drawn, not typed.** `⏮` and `⏭` are not in Inter, and the font that
//! fills in for them on most Linux systems is a colour emoji set — the buttons
//! came out as glossy blue tiles. Two triangles and a bar cannot fall back to
//! anything, and they are flat and square like everything else.

use gpui::{Bounds, IntoElement, Pixels, Rgba, Styled, canvas, fill, point, px, size};

#[derive(Clone, Copy)]
pub enum Icon {
    Play,
    Pause,
    Previous,
    Next,
    Shuffle,
    Repeat,
    RepeatOne,
    Lyrics,
    Queue,
    Volume,
    Search,
    Autoplay,
    PlayNext,
    Star,
    Add,
}

/// `icon` in a `side`-pixel square, in one colour.
pub fn icon(icon: Icon, side: f32, colour: Rgba) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint(icon, bounds, colour, window),
    )
    .size(px(side))
}

/// The line icons, drawn as strokes: a list of polylines in a unit square.
fn strokes(icon: Icon) -> &'static [&'static [(f32, f32)]] {
    match icon {
        Icon::Shuffle => &[
            &[(0.08, 0.28), (0.3, 0.28), (0.7, 0.72), (0.92, 0.72)],
            &[(0.08, 0.72), (0.3, 0.72), (0.7, 0.28), (0.92, 0.28)],
            &[(0.8, 0.16), (0.92, 0.28), (0.8, 0.4)],
            &[(0.8, 0.6), (0.92, 0.72), (0.8, 0.84)],
        ],
        Icon::Repeat | Icon::RepeatOne => &[
            &[(0.12, 0.55), (0.12, 0.3), (0.88, 0.3)],
            &[(0.76, 0.18), (0.88, 0.3), (0.76, 0.42)],
            &[(0.88, 0.45), (0.88, 0.7), (0.12, 0.7)],
            &[(0.24, 0.58), (0.12, 0.7), (0.24, 0.82)],
        ],
        Icon::Lyrics => &[
            &[(0.12, 0.2), (0.88, 0.2)],
            &[(0.12, 0.4), (0.62, 0.4)],
            &[(0.12, 0.6), (0.88, 0.6)],
            &[(0.12, 0.8), (0.5, 0.8)],
        ],
        // Infinity, as Apple Music marks autoplay: a lemniscate in one stroke.
        Icon::Autoplay => &[&[
            (0.94, 0.50),
            (0.90, 0.62),
            (0.80, 0.68),
            (0.71, 0.67),
            (0.63, 0.63),
            (0.56, 0.57),
            (0.50, 0.50),
            (0.44, 0.43),
            (0.37, 0.37),
            (0.29, 0.33),
            (0.20, 0.32),
            (0.10, 0.38),
            (0.06, 0.50),
            (0.10, 0.62),
            (0.20, 0.68),
            (0.29, 0.67),
            (0.37, 0.63),
            (0.44, 0.57),
            (0.50, 0.50),
            (0.56, 0.43),
            (0.63, 0.37),
            (0.71, 0.33),
            (0.80, 0.32),
            (0.90, 0.38),
            (0.94, 0.50),
        ]],
        Icon::Star => &[&[
            (0.5, 0.09),
            (0.6, 0.39),
            (0.92, 0.39),
            (0.66, 0.58),
            (0.76, 0.89),
            (0.5, 0.7),
            (0.24, 0.89),
            (0.34, 0.58),
            (0.08, 0.39),
            (0.4, 0.39),
            (0.5, 0.09),
        ]],
        // The queue's list with the new line going in at the top, under the
        // playing one: play next, where `Queue` adds at the end.
        Icon::PlayNext => &[
            &[(0.1, 0.24), (0.5, 0.24)],
            &[(0.76, 0.06), (0.76, 0.42)],
            &[(0.58, 0.24), (0.94, 0.24)],
            &[(0.1, 0.56), (0.9, 0.56)],
            &[(0.1, 0.84), (0.9, 0.84)],
        ],
        Icon::Add => &[&[(0.5, 0.14), (0.5, 0.86)], &[(0.14, 0.5), (0.86, 0.5)]],
        Icon::Queue => &[
            &[(0.1, 0.22), (0.62, 0.22)],
            &[(0.1, 0.46), (0.62, 0.46)],
            &[(0.1, 0.7), (0.42, 0.7)],
            &[(0.76, 0.56), (0.76, 0.9)],
            &[(0.6, 0.73), (0.92, 0.73)],
        ],
        Icon::Volume => &[
            &[
                (0.1, 0.38),
                (0.28, 0.38),
                (0.52, 0.16),
                (0.52, 0.84),
                (0.28, 0.62),
                (0.1, 0.62),
                (0.1, 0.38),
            ],
            &[(0.68, 0.36), (0.76, 0.5), (0.68, 0.64)],
            &[(0.8, 0.22), (0.94, 0.5), (0.8, 0.78)],
        ],
        Icon::Search => &[
            &[
                (0.42, 0.12),
                (0.66, 0.2),
                (0.74, 0.44),
                (0.66, 0.66),
                (0.42, 0.74),
                (0.18, 0.66),
                (0.1, 0.44),
                (0.18, 0.2),
                (0.42, 0.12),
            ],
            &[(0.66, 0.66), (0.9, 0.9)],
        ],
        _ => &[],
    }
}

fn paint(icon: Icon, b: Bounds<Pixels>, colour: Rgba, window: &mut gpui::Window) {
    let lines = strokes(icon);
    if !lines.is_empty() {
        let (x, y) = (b.origin.x, b.origin.y);
        let (w, h) = (b.size.width, b.size.height);
        let weight = (w * 0.11).max(px(1.4));
        for line in lines {
            let mut path = gpui::PathBuilder::stroke(weight);
            for (i, &(fx, fy)) in line.iter().enumerate() {
                let at = point(x + w * fx, y + h * fy);
                if i == 0 {
                    path.move_to(at);
                } else {
                    path.line_to(at);
                }
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, colour);
            }
        }
        // "Repeat one" is repeat with a mark in the middle of the loop.
        if matches!(icon, Icon::RepeatOne) {
            window.paint_quad(fill(
                Bounds::new(point(x + w * 0.44, y + h * 0.42), size(w * 0.12, h * 0.16)),
                colour,
            ));
        }
        return;
    }
    let (x, y) = (b.origin.x, b.origin.y);
    let (w, h) = (b.size.width, b.size.height);
    let at = |fx: f32, fy: f32| point(x + w * fx, y + h * fy);
    let mut triangle = |a, b2, c| {
        let mut path = gpui::PathBuilder::fill();
        path.move_to(a);
        path.line_to(b2);
        path.line_to(c);
        path.close();
        if let Ok(path) = path.build() {
            window.paint_path(path, colour);
        }
    };
    match icon {
        Icon::Play => triangle(at(0.22, 0.12), at(0.88, 0.5), at(0.22, 0.88)),
        Icon::Previous => triangle(at(0.86, 0.16), at(0.30, 0.5), at(0.86, 0.84)),
        Icon::Next => triangle(at(0.14, 0.16), at(0.70, 0.5), at(0.14, 0.84)),
        _ => {}
    }
    let bar = |fx: f32, fw: f32, fy: f32, fh: f32| {
        fill(Bounds::new(at(fx, fy), size(w * fw, h * fh)), colour)
    };
    match icon {
        Icon::Pause => {
            window.paint_quad(bar(0.22, 0.2, 0.14, 0.72));
            window.paint_quad(bar(0.58, 0.2, 0.14, 0.72));
        }
        Icon::Previous => window.paint_quad(bar(0.14, 0.12, 0.16, 0.68)),
        Icon::Next => window.paint_quad(bar(0.74, 0.12, 0.16, 0.68)),
        _ => {}
    }
}
