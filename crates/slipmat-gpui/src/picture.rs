// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The background picture, scaled once to what a screen can show.
//!
//! **gpui decodes an image at its full size and keeps it.** A 7344×4146
//! wallpaper was 116 MB in the window and the same again in the GPU driver's
//! upload memory — two thirds of everything the window held — for a picture
//! drawn behind a veil. So it is scaled once, off the window's thread, into
//! the cache, and only the copy is ever drawn.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// The long side of the copy: a 1440p screen's width, more than a veiled
/// picture needs anywhere.
const LONG_SIDE: u32 = 2560;

/// The copy of `original` to draw, made now if it is not in the cache yet.
/// Slow on a large picture: call it off the window's thread.
pub fn scaled(original: &Path) -> Result<PathBuf> {
    let meta =
        std::fs::metadata(original).with_context(|| format!("reading {}", original.display()))?;
    let mut key = DefaultHasher::new();
    original.hash(&mut key);
    meta.len().hash(&mut key);
    meta.modified().ok().hash(&mut key);
    let dir = slipmat_core::paths::cache_dir()
        .context("no cache directory")?
        .join("background");
    let copy = dir.join(format!("{:016x}.jpg", key.finish()));
    if copy.is_file() {
        return Ok(copy);
    }

    let picture =
        image::open(original).with_context(|| format!("decoding {}", original.display()))?;
    let picture = if picture.width().max(picture.height()) > LONG_SIDE {
        picture.resize(LONG_SIDE, LONG_SIDE, image::imageops::FilterType::Triangle)
    } else {
        picture
    };
    std::fs::create_dir_all(&dir).context("creating the background cache")?;
    // Written beside and renamed, so a window drawing the cache never reads
    // half a file.
    let partial = copy.with_extension("partial");
    picture
        .to_rgb8()
        .save_with_format(&partial, image::ImageFormat::Jpeg)
        .context("writing the scaled background")?;
    std::fs::rename(&partial, &copy).context("placing the scaled background")?;
    Ok(copy)
}
