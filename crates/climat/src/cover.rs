// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The album cover, in a terminal.
//!
//! **Two pixels a cell.** `▀` with the top pixel as its foreground and the
//! bottom one as its background makes a cell two square-ish pixels, so a cover
//! twenty cells wide is twenty by twenty and reads as the record, not a smear.
//!
//! **Unless the terminal can show the real thing.** Two pixels a cell is a
//! mosaic, and a cover that small reads as a blur. A terminal that speaks the
//! kitty graphics protocol is sent the picture itself and scales it into the
//! cells at full resolution; the cells underneath are left blank for it.
//!
//! The files are core's artwork cache, shared with the daemon and the other
//! clients. The now-playing cover is the daemon's; grid tiles are fetched by
//! `art`. Each is decoded once per size and kept; the frame loop only copies
//! colours, or moves placements the terminal already holds.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::sync::OnceLock;

use image::imageops::FilterType;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

thread_local! {
    /// Half-block covers already worked out, by file and width. A grid is a
    /// screenful of them, redrawn on every frame, so each is decoded once.
    static CACHE: RefCell<HashMap<(String, u16), Vec<Line<'static>>>> =
        RefCell::new(HashMap::new());
    /// Where the frame just drawn wants pictures, and where they are now.
    /// Placing is IO, which drawing does not do, so the frame says where and
    /// `sync` does it once the cells are on screen.
    static WANTED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
    static PLACED: RefCell<Vec<Placement>> = const { RefCell::new(Vec::new()) };
    /// The pictures the terminal already holds, by file and size, and the id
    /// each was given — so scrolling a grid moves placements, not pixels.
    static SENT: RefCell<HashMap<(String, u32), u32>> = RefCell::new(HashMap::new());
    static STALE: Cell<bool> = const { Cell::new(false) };
}

/// Where this client's image ids start, clear of anything else's.
const FIRST_ID: u32 = 7_410_001;
/// The now-playing cover is sent at the cache's own 512px; a grid tile is a
/// few hundred pixels on screen, and sending more would only slow a scroll.
const SEND_PX: u32 = 512;
const TILE_PX: u32 = 240;
/// Pictures the terminal is asked to hold before they are all dropped and
/// sent again as needed. A long scroll must not grow its memory forever.
const KEEP: usize = 240;
/// The escape payload is sent in pieces no longer than the protocol allows.
const CHUNK: usize = 4096;
/// Cached half-block covers, likewise.
const KEEP_CELLS: usize = 400;

#[derive(Clone, PartialEq)]
struct Placement {
    path: String,
    px: u32,
    x: u16,
    y: u16,
    cols: u16,
    rows: u16,
}

/// Whether the terminal draws pictures, decided once from where we run.
///
/// **From the environment, not a query.** kitty, WezTerm and Ghostty announce
/// themselves; asking instead would cost another round trip at start-up. tmux
/// is excluded: it swallows the protocol unless configured to pass it, and a
/// cover that silently never appears is worse than a mosaic that does.
pub fn graphics() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        if !var("TMUX").is_empty() || var("TERM").starts_with("screen") {
            return false;
        }
        !var("KITTY_WINDOW_ID").is_empty()
            || var("TERM") == "xterm-kitty"
            || var("TERM") == "xterm-ghostty"
            || matches!(var("TERM_PROGRAM").as_str(), "WezTerm" | "ghostty")
    })
}

/// How many lines a square picture `cols` wide takes: from the cell's real
/// shape when the terminal shows pictures and reports it, else two pixels a
/// cell.
pub fn rows_for(cols: u16) -> u16 {
    if !graphics() {
        return cols / 2;
    }
    let ratio = crossterm::terminal::window_size()
        .ok()
        .filter(|w| w.width > 0 && w.height > 0 && w.columns > 0 && w.rows > 0)
        .map(|w| {
            (f32::from(w.width) / f32::from(w.columns)) / (f32::from(w.height) / f32::from(w.rows))
        })
        .unwrap_or(0.5);
    (f32::from(cols) * ratio).round().max(1.0) as u16
}

/// Ask for the now-playing cover at these cells in the frame being drawn.
pub fn want(path: Option<&str>, x: u16, y: u16, cols: u16, rows: u16) {
    if let Some(path) = path {
        ask(path, SEND_PX, x, y, cols, rows);
    }
}

/// Ask for a grid tile's cover at these cells.
pub fn want_tile(path: &str, x: u16, y: u16, cols: u16, rows: u16) {
    ask(path, TILE_PX, x, y, cols, rows);
}

/// A frame that does not ask for a picture takes it away.
fn ask(path: &str, px: u32, x: u16, y: u16, cols: u16, rows: u16) {
    WANTED.with(|w| {
        w.borrow_mut().push(Placement {
            path: path.to_string(),
            px,
            x,
            y,
            cols,
            rows,
        })
    });
}

/// The screen was cleared under us — a resize. kitty frees the pictures with
/// the cells, so they are sent again, not only put back.
pub fn invalidate() {
    STALE.with(|s| s.set(true));
}

/// Make the terminal show what the last frame asked for. Call after each
/// draw; it writes nothing when nothing changed, which is almost every frame.
pub fn sync(out: &mut impl Write) -> std::io::Result<()> {
    if !graphics() {
        return Ok(());
    }
    let wanted = WANTED.with(|w| std::mem::take(&mut *w.borrow_mut()));
    let placed = PLACED.with(|p| p.borrow().clone());
    let stale = STALE.with(|s| s.replace(false));
    if wanted == placed && !stale {
        return Ok(());
    }
    // Take every placement down and keep the pixels: a scroll is a move.
    write!(out, "\x1b_Ga=d,d=a,q=2\x1b\\")?;
    if stale || SENT.with(|s| s.borrow().len()) > KEEP {
        write!(out, "\x1b_Ga=d,d=A,q=2\x1b\\")?;
        SENT.with(|s| s.borrow_mut().clear());
    }
    for (n, p) in wanted.iter().enumerate() {
        let Some(id) = sent(out, &p.path, p.px)? else {
            continue;
        };
        // Saved and restored around the placement: ratatui keeps its own
        // idea of where the cursor is, and must not be surprised.
        write!(
            out,
            "\x1b7\x1b[{};{}H\x1b_Ga=p,i={id},p={},c={},r={},C=1,q=2\x1b\\\x1b8",
            p.y + 1,
            p.x + 1,
            n + 1,
            p.cols,
            p.rows
        )?;
    }
    out.flush()?;
    PLACED.with(|p| *p.borrow_mut() = wanted);
    Ok(())
}

/// The terminal's id for this picture, sending it first if it has not got
/// it. None when the file will not decode, which is a blank, not an error.
fn sent(out: &mut impl Write, path: &str, px: u32) -> std::io::Result<Option<u32>> {
    let key = (path.to_string(), px);
    if let Some(id) = SENT.with(|s| s.borrow().get(&key).copied()) {
        return Ok(Some(id));
    }
    let Some(data) = encoded(path, px) else {
        return Ok(None);
    };
    let id = SENT.with(|s| FIRST_ID + s.borrow().len() as u32);
    let bytes = data.as_bytes();
    let mut chunks = bytes.chunks(CHUNK).peekable();
    let mut first = true;
    while let Some(chunk) = chunks.next() {
        let more = u8::from(chunks.peek().is_some());
        if first {
            write!(out, "\x1b_Ga=t,f=100,i={id},q=2,m={more};")?;
            first = false;
        } else {
            write!(out, "\x1b_Gm={more};")?;
        }
        out.write_all(chunk)?;
        out.write_all(b"\x1b\\")?;
    }
    SENT.with(|s| s.borrow_mut().insert(key, id));
    Ok(Some(id))
}

/// Take every picture away, on the way out.
pub fn clear(out: &mut impl Write) {
    if graphics() {
        let _ = write!(out, "\x1b_Ga=d,d=A,q=2\x1b\\");
        let _ = out.flush();
    }
}

/// The cover as base64 PNG, no larger than `px` a side.
fn encoded(path: &str, px: u32) -> Option<String> {
    let image = image::open(path).ok()?;
    let image = if image.width() > px || image.height() > px {
        image.resize(px, px, FilterType::Triangle)
    } else {
        image
    };
    let mut png = Vec::new();
    image
        .to_rgb8()
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .ok()?;
    Some(base64(&png))
}

/// Standard base64. Twenty lines here rather than a dependency for one call.
fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(TABLE[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The cover at `cols` cells wide and `cols / 2` lines tall, or nothing when
/// there is no file or it will not decode — a missing cover is a blank space,
/// never an error on screen.
pub fn lines(path: Option<&str>, cols: u16) -> Vec<Line<'static>> {
    let Some(path) = path else {
        return Vec::new();
    };
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > KEEP_CELLS {
            cache.clear();
        }
        // Kept even when empty, so a file that will not decode is tried once
        // rather than ten times a second.
        cache
            .entry((path.to_string(), cols))
            .or_insert_with(|| decode(path, cols).unwrap_or_default())
            .clone()
    })
}

fn decode(path: &str, cols: u16) -> Option<Vec<Line<'static>>> {
    if cols == 0 {
        return None;
    }
    let size = u32::from(cols);
    let image = image::open(path)
        .ok()?
        .resize_exact(size, size, FilterType::Triangle)
        .to_rgb8();
    let px = |x: u32, y: u32| {
        let [r, g, b] = image.get_pixel(x, y).0;
        Color::Rgb(r, g, b)
    };
    Some(
        (0..size / 2)
            .map(|row| {
                Line::from(
                    (0..size)
                        .map(|x| {
                            Span::styled(
                                "▀",
                                Style::new().fg(px(x, row * 2)).bg(px(x, row * 2 + 1)),
                            )
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn no_cover_is_a_blank_rather_than_a_failure() {
        assert!(lines(None, 20).is_empty());
        assert!(lines(Some("/nonexistent/cover.jpg"), 20).is_empty());
    }

    #[test]
    fn a_cover_is_half_as_tall_as_it_is_wide() {
        let dir = std::env::temp_dir().join(format!("climat-cover-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("c.png");
        image::RgbImage::from_pixel(64, 64, image::Rgb([200, 30, 40]))
            .save(&file)
            .expect("write png");
        let drawn = lines(file.to_str(), 10);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(drawn.len(), 5);
        assert!(drawn.iter().all(|l| l.spans.len() == 10));
    }
}
