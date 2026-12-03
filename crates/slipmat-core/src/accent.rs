// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! An accent colour taken from the record that is playing.
//!
//! **The colour the cover is about, not the colour it has most of.** Most
//! covers are mostly background — black, white, grey, a wash of skin — and
//! an average of all of it is mud. So grey pixels do not vote, and the rest
//! vote by hue, weighted by how vivid they are: a red logo on a black sleeve
//! is red. A cover with no colour in it at all gives `None`, and the client
//! keeps its own accent.
//!
//! **Then made legible.** The winning hue keeps its identity but not its
//! lightness: it is lifted until it stands out against a dark ground, because
//! the accent is what marks the current row and the play button, and a deep
//! navy taken faithfully from a sleeve would mark nothing. One flat colour,
//! never a blend.

use std::path::Path;

use image::imageops::FilterType;

/// Pixels sampled per side: plenty to find a hue, cheap enough per track.
const SAMPLE: u32 = 48;
/// Hue buckets, in degrees each.
const BUCKET: f32 = 15.;
/// Below this saturation a pixel is grey and does not vote.
const GREY: f32 = 0.22;
/// A hue needs at least this share of the cover's votes to count, so a few
/// stray pixels cannot pick the colour.
const MIN_SHARE: f32 = 0.04;
/// Contrast against the ground the accent is drawn on, at least.
const CONTRAST: f32 = 4.5;

/// The cover's accent as RGB, legible against `ground`, or `None` when the
/// cover has no colour to give or cannot be read.
pub fn from_cover(path: &Path, ground: [u8; 3]) -> Option<[u8; 3]> {
    let image = image::open(path)
        .ok()?
        .resize_exact(SAMPLE, SAMPLE, FilterType::Triangle)
        .to_rgb8();
    let hue = dominant_hue(image.pixels().map(|p| p.0))?;
    Some(legible(hue, ground))
}

/// The hue with the most vivid vote, as `(hue, saturation)` of its average.
fn dominant_hue(pixels: impl Iterator<Item = [u8; 3]>) -> Option<(f32, f32)> {
    let buckets = (360. / BUCKET) as usize;
    // Per bucket: total weight, and the weighted sums of the hue's sine and
    // cosine (hue is circular) and of saturation.
    let mut votes = vec![(0f32, 0f32, 0f32, 0f32); buckets];
    let mut total = 0f32;
    for rgb in pixels {
        let (h, s, l) = hsl(rgb);
        total += 1.;
        if s < GREY || !(0.12..=0.92).contains(&l) {
            continue;
        }
        // Vivid and mid-lightness pixels count most: that is where colour is.
        let weight = s * (1. - (l - 0.5).abs() * 2.).max(0.2);
        let b = &mut votes[((h / BUCKET) as usize).min(buckets - 1)];
        let r = h.to_radians();
        b.0 += weight;
        b.1 += r.sin() * weight;
        b.2 += r.cos() * weight;
        b.3 += s * weight;
    }
    // Neighbouring buckets together, so a hue on a bucket edge is not split
    // in two and outvoted by a smaller one sitting in a single bucket.
    let (best, score) = (0..buckets)
        .map(|i| {
            let around = [(i + buckets - 1) % buckets, i, (i + 1) % buckets];
            (i, around.iter().map(|&j| votes[j].0).sum::<f32>())
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    if total == 0. || score / total < MIN_SHARE {
        return None;
    }
    // Averaged over the whole winning window, not its middle bucket: a tie
    // between windows can land on a middle that holds no votes of its own.
    let (w, sin, cos, sat) = [(best + buckets - 1) % buckets, best, (best + 1) % buckets]
        .iter()
        .map(|&j| votes[j])
        .fold((0., 0., 0., 0.), |a, b| {
            (a.0 + b.0, a.1 + b.1, a.2 + b.2, a.3 + b.3)
        });
    if w == 0. {
        return None;
    }
    let hue = sin.atan2(cos).to_degrees().rem_euclid(360.);
    Some((hue, sat / w))
}

/// The hue at a saturation and lightness that read on `ground`.
fn legible((hue, saturation): (f32, f32), ground: [u8; 3]) -> [u8; 3] {
    let s = saturation.clamp(0.55, 0.9);
    let dark_ground = luminance(ground) < 0.5;
    let mut l: f32 = if dark_ground { 0.55 } else { 0.42 };
    let mut rgb = from_hsl(hue, s, l);
    // Step lightness away from the ground until the contrast holds.
    for _ in 0..40 {
        if contrast(rgb, ground) >= CONTRAST {
            break;
        }
        l = if dark_ground { l + 0.01 } else { l - 0.01 }.clamp(0., 1.);
        rgb = from_hsl(hue, s, l);
    }
    rgb
}

fn hsl([r, g, b]: [u8; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (r as f32 / 255., g as f32 / 255., b as f32 / 255.);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.;
    let d = max - min;
    if d == 0. {
        return (0., 0., l);
    }
    let s = d / (1. - (2. * l - 1.).abs());
    let h = if max == r {
        60. * ((g - b) / d).rem_euclid(6.)
    } else if max == g {
        60. * ((b - r) / d + 2.)
    } else {
        60. * ((r - g) / d + 4.)
    };
    (h, s.clamp(0., 1.), l)
}

fn from_hsl(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1. - (2. * l - 1.).abs()) * s;
    let x = c * (1. - ((h / 60.).rem_euclid(2.) - 1.).abs());
    let m = l - c / 2.;
    let (r, g, b) = match (h / 60.) as u32 {
        0 => (c, x, 0.),
        1 => (x, c, 0.),
        2 => (0., c, x),
        3 => (0., x, c),
        4 => (x, 0., c),
        _ => (c, 0., x),
    };
    let to = |v: f32| ((v + m).clamp(0., 1.) * 255.).round() as u8;
    [to(r), to(g), to(b)]
}

/// WCAG relative luminance.
fn luminance(rgb: [u8; 3]) -> f32 {
    let channel = |v: u8| {
        let v = v as f32 / 255.;
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GROUND: [u8; 3] = [0x14, 0x12, 0x13];

    fn cover(pixels: Vec<[u8; 3]>) -> Option<[u8; 3]> {
        dominant_hue(pixels.into_iter()).map(|h| legible(h, GROUND))
    }

    #[test]
    fn a_red_mark_on_a_black_sleeve_is_red() {
        // Mostly black, a fifth red: black does not vote, so red wins.
        let mut px = vec![[5, 5, 5]; 800];
        px.extend(vec![[200, 20, 30]; 200]);
        let [r, g, b] = cover(px).expect("has colour");
        assert!(r > 150 && g < 120 && b < 140, "got {r},{g},{b}");
    }

    #[test]
    fn a_colourless_cover_gives_no_accent() {
        let mut px = vec![[240, 240, 240]; 500];
        px.extend(vec![[20, 20, 20]; 500]);
        px.extend(vec![[128, 128, 128]; 500]);
        assert_eq!(cover(px), None);
    }

    #[test]
    fn a_dark_hue_is_lifted_until_it_reads() {
        // Navy, faithfully, would be invisible on the ground.
        let px = vec![[10, 20, 90]; 1000];
        let accent = cover(px).expect("has colour");
        assert!(contrast(accent, GROUND) >= CONTRAST);
        let (h, _, _) = hsl(accent);
        assert!((200. ..260.).contains(&h), "kept its hue, got {h}");
    }

    #[test]
    fn the_hue_survives_the_trip_through_hsl() {
        for rgb in [[255, 74, 94], [30, 200, 120], [90, 60, 220]] {
            let (h, s, l) = hsl(rgb);
            let back = from_hsl(h, s, l);
            for i in 0..3 {
                assert!(
                    (back[i] as i32 - rgb[i] as i32).abs() <= 1,
                    "{rgb:?} -> {back:?}"
                );
            }
        }
    }
}
