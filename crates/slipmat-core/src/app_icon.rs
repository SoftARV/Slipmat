// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's icon, when a person chose their own.
//!
//! **One picture, three readers.** The launcher, the taskbar and the shell's
//! media controls all take the icon from the launcher entry's `Icon=`; the
//! tray takes it from the daemon. So the chosen picture is kept once, under
//! the config directory, and each reader is pointed at it:
//!
//! - the entries get a per-user copy in `$XDG_DATA_HOME/applications` whose
//!   `Icon=` is the picture's path — the spec's own way to override a
//!   packaged entry, and undone by deleting the copy;
//! - the tray is sent the pixels, because a theme name cannot name a file.
//!
//! The picture is stored under a new name each time it changes, because
//! shells cache an icon by its path: the same path with new pixels would keep
//! showing the old ones until the next login.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};

use crate::{APP_ID, paths};

/// The entries whose icon follows the choice: the GTK client's and the GPUI
/// client's. A missing one is skipped — not every install has both.
const ENTRIES: [&str; 2] = [APP_ID, "dev.miguelrincon.Slipmat.Gpui"];

/// Marks a per-user entry as written here, so resetting only ever deletes
/// what this module made.
const MARK: &str = "X-Slipmat-CustomIcon=true";

/// Big enough for a HiDPI app grid; anything larger is bytes nobody sees.
const SIDE: u32 = 512;

fn dir() -> Option<PathBuf> {
    Some(paths::config_dir()?.join("icon"))
}

/// The chosen picture, if there is one.
pub fn current() -> Option<PathBuf> {
    std::fs::read_dir(dir()?)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| p.extension().is_some_and(|x| x == "png"))
}

/// Make `source` the icon: squared, scaled, kept, and the entries pointed at
/// it. Returns where it was kept. Decodes a picture: call it off a UI thread.
pub fn set(source: &Path) -> Result<PathBuf> {
    let picture = image::open(source)
        .with_context(|| format!("{} is not a PNG or JPEG picture", source.display()))?;
    let side = picture.width().min(picture.height());
    let square = picture.crop_imm(
        (picture.width() - side) / 2,
        (picture.height() - side) / 2,
        side,
        side,
    );
    let square = if side > SIDE {
        square.resize_exact(SIDE, SIDE, image::imageops::FilterType::Lanczos3)
    } else {
        square
    };

    let dir = dir().context("no config directory")?;
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).context("creating the icon directory")?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let kept = dir.join(format!("{stamp}.png"));
    square
        .to_rgba8()
        .save_with_format(&kept, image::ImageFormat::Png)
        .context("writing the icon")?;
    apply()?;
    Ok(kept)
}

/// Go back to the shipped icon.
pub fn reset() -> Result<()> {
    if let Some(dir) = dir() {
        match std::fs::remove_dir_all(&dir) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => {
                return Err(err).context("removing the chosen icon");
            }
            _ => {}
        }
    }
    apply()
}

/// Make the launcher entries agree with what is chosen. Idempotent, so it is
/// also run at startup: `make install` or a package upgrade rewrites an
/// entry, and would otherwise quietly bring the old icon back.
pub fn apply() -> Result<()> {
    let chosen = current();
    let Some(home) = paths::data_home() else {
        return Ok(());
    };
    for id in ENTRIES {
        let name = format!("{id}.desktop");
        let user = home.join("applications").join(&name);
        let packaged = paths::data_dirs()
            .into_iter()
            .map(|d| d.join("applications").join(&name))
            .find(|p| p.is_file() && *p != user);
        let ours = std::fs::read_to_string(&user).ok();
        let base = ours.clone().or_else(|| {
            packaged
                .as_ref()
                .and_then(|p| std::fs::read_to_string(p).ok())
        });
        let Some(base) = base else {
            continue;
        };
        match &chosen {
            Some(icon) => {
                let text = with_icon(&base, &icon.display().to_string(), true);
                if ours.as_deref() != Some(text.as_str()) {
                    write(&user, &text)?;
                }
            }
            None if ours
                .as_deref()
                .is_some_and(|t| t.lines().any(|l| l == MARK)) =>
            {
                if packaged.is_some() {
                    std::fs::remove_file(&user).context("removing the icon override")?;
                } else {
                    // The per-user entry *is* the install: restore it in place.
                    write(&user, &with_icon(&base, APP_ID, false))?;
                }
            }
            None => {}
        }
    }
    Ok(())
}

fn write(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).context("creating the applications directory")?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

/// `entry` with its main group's `Icon=` set to `icon`, marked or not.
/// Actions' own `Icon=` lines are another group's and are left alone.
fn with_icon(entry: &str, icon: &str, marked: bool) -> String {
    let mut out = String::with_capacity(entry.len() + 64);
    let mut main = false;
    let mut done = false;
    for line in entry.lines() {
        if line.starts_with('[') {
            if main && !done {
                push_icon(&mut out, icon, marked);
                done = true;
            }
            main = line.trim() == "[Desktop Entry]";
        }
        if line == MARK {
            continue;
        }
        if main && !done && line.starts_with("Icon=") {
            push_icon(&mut out, icon, marked);
            done = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    if main && !done {
        push_icon(&mut out, icon, marked);
    }
    out
}

fn push_icon(out: &mut String, icon: &str, marked: bool) {
    out.push_str("Icon=");
    out.push_str(icon);
    out.push('\n');
    if marked {
        out.push_str(MARK);
        out.push('\n');
    }
}

/// The chosen icon as a tray wants it: `side`-pixel ARGB32, big-endian.
pub fn argb(side: u32) -> Option<(u32, Vec<u8>)> {
    let picture = image::open(current()?).ok()?;
    let rgba = picture
        .resize_exact(side, side, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let data = rgba
        .pixels()
        .flat_map(|p| [p[3], p[0], p[1], p[2]])
        .collect();
    Some((side, data))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTRY: &str = "[Desktop Entry]\nName=Slipmat\nIcon=dev.miguelrincon.Slipmat\nExec=slipmat\n\n[Desktop Action next]\nIcon=media-skip-forward\n";

    #[test]
    fn only_the_main_group_icon_changes() {
        let out = with_icon(ENTRY, "/x/1.png", true);
        assert!(out.contains("Icon=/x/1.png\nX-Slipmat-CustomIcon=true\nExec=slipmat"));
        assert!(out.contains("Icon=media-skip-forward"));
    }

    #[test]
    fn resetting_restores_the_entry_exactly() {
        let custom = with_icon(ENTRY, "/x/1.png", true);
        assert_eq!(with_icon(&custom, APP_ID, false), ENTRY);
    }

    #[test]
    fn an_entry_without_an_icon_gets_one_in_its_main_group() {
        let out = with_icon("[Desktop Entry]\nName=S\n[Other]\nK=v\n", "/i.png", false);
        assert_eq!(out, "[Desktop Entry]\nName=S\nIcon=/i.png\n[Other]\nK=v\n");
    }
}
