// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The app's look: an accent colour and one flat stylesheet.
//!
//! **Flat and square, on purpose.** Every surface is a solid colour, every
//! corner is square, and separation comes from 1px rules rather than shadows
//! or tints. No gradients, no blur, no translucent veils: a list of music is
//! typography and covers, and anything drawn between them is noise.
//!
//! The palette is set through libadwaita's own variables (`--window-bg-color`
//! and friends), so every stock widget picks it up without a selector of its
//! own. Light or dark is asked of `AdwStyleManager` and the sheet reloaded when
//! it flips: an app stylesheet's `prefers-color-scheme` query does not follow
//! a scheme the app forced in Preferences.
//!
//! One provider, replaced only when the accent preference changes. Nothing
//! here changes per track: an earlier version repainted a blurred cover behind
//! the player and reparsed CSS at 60fps for a third of a second on every track
//! change, which is restyling the whole window to draw a gradient.

use relm4::adw;
use relm4::gtk::{self, gdk};

/// Accent choices offered in Preferences.
///
/// Apple Music red is the default: it is the app's own subject, and GNOME's
/// blue says nothing about what this program is for. Following the system
/// accent stays available for anyone who wants their desktop to match.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Accent {
    #[default]
    AppleRed,
    System,
    Blue,
    Purple,
    Green,
    Orange,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::AppleRed,
        Self::System,
        Self::Blue,
        Self::Purple,
        Self::Green,
        Self::Orange,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::AppleRed => "Apple Music Red",
            Self::System => "Follow System",
            Self::Blue => "Blue",
            Self::Purple => "Purple",
            Self::Green => "Green",
            Self::Orange => "Orange",
        }
    }

    /// What lands in the ini file.
    pub fn id(self) -> &'static str {
        match self {
            Self::AppleRed => "apple-red",
            Self::System => "system",
            Self::Blue => "blue",
            Self::Purple => "purple",
            Self::Green => "green",
            Self::Orange => "orange",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "system" => Self::System,
            "blue" => Self::Blue,
            "purple" => Self::Purple,
            "green" => Self::Green,
            "orange" => Self::Orange,
            _ => Self::AppleRed,
        }
    }

    pub fn index(self) -> u32 {
        Self::ALL.iter().position(|a| *a == self).unwrap_or(0) as u32
    }

    pub fn from_index(i: u32) -> Self {
        Self::ALL.get(i as usize).copied().unwrap_or_default()
    }

    /// `(background, foreground)`. `None` means "leave libadwaita alone", which
    /// is how Follow System works — the desktop's own accent is already in
    /// those variables and the right move is to write nothing over it.
    fn colors(self) -> Option<(&'static str, &'static str)> {
        match self {
            // Apple Music's own red. Paired with white text: at this lightness
            // black would not meet contrast on a filled button.
            Self::AppleRed => Some(("#fa243c", "#ffffff")),
            Self::System => None,
            Self::Blue => Some(("#3584e4", "#ffffff")),
            Self::Purple => Some(("#9141ac", "#ffffff")),
            Self::Green => Some(("#2ec27e", "#ffffff")),
            Self::Orange => Some(("#e66100", "#ffffff")),
        }
    }
}

thread_local! {
    static BASE: gtk::CssProvider = gtk::CssProvider::new();
    /// What the sheet was last built with, so a theme flip can rebuild it.
    static ACCENT: std::cell::Cell<Accent> = const { std::cell::Cell::new(Accent::AppleRed) };
}

/// Install the provider. Called once, before the window is shown.
pub fn init(accent: Accent) {
    let Some(display) = gdk::Display::default() else {
        // No display means no styling to do, and certainly nothing to fail on.
        return;
    };
    BASE.with(|p| {
        gtk::style_context_add_provider_for_display(
            &display,
            p,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        )
    });
    set_accent(accent);
    adw::StyleManager::default().connect_dark_notify(|_| set_accent(ACCENT.with(|a| a.get())));
}

/// Apply an accent, and the stylesheet that goes with it.
pub fn set_accent(accent: Accent) {
    ACCENT.with(|a| a.set(accent));
    let accent_rules = match accent.colors() {
        Some((bg, fg)) => format!(
            ":root {{
                 --accent-bg-color: {bg};
                 --accent-fg-color: {fg};
                 --accent-color: {bg};
             }}"
        ),
        None => String::new(),
    };
    BASE.with(|p| {
        p.load_from_string(&format!(
            "{accent_rules}\n{}\n{SHAPE}\n{PARTS}",
            palette(adw::StyleManager::default().is_dark())
        ))
    });
}

fn palette(dark: bool) -> &'static str {
    if dark { DARK } else { LIGHT }
}

/// Warm paper and ink. Neutral greys with a slight warmth read as chosen;
/// Adwaita's blue-greys read as the default.
const LIGHT: &str = "
:root {
    --window-bg-color: #f4f3ef;
    --window-fg-color: #161616;
    --view-bg-color: #f4f3ef;
    --view-fg-color: #161616;
    --headerbar-bg-color: #f4f3ef;
    --headerbar-fg-color: #161616;
    --headerbar-backdrop-color: #f4f3ef;
    --headerbar-border-color: #d9d7d0;
    --headerbar-shade-color: transparent;
    --sidebar-bg-color: #ebe9e3;
    --sidebar-fg-color: #161616;
    --sidebar-backdrop-color: #ebe9e3;
    --sidebar-border-color: #d9d7d0;
    --sidebar-shade-color: transparent;
    --secondary-sidebar-bg-color: #ebe9e3;
    --card-bg-color: #ffffff;
    --card-fg-color: #161616;
    --card-shade-color: transparent;
    --popover-bg-color: #ffffff;
    --popover-fg-color: #161616;
    --dialog-bg-color: #f4f3ef;
    --dialog-fg-color: #161616;
    --thumbnail-bg-color: #e4e2db;
    --border-color: #d9d7d0;
    --shade-color: transparent;
}
";

/// Near-black, not Adwaita's blue-grey, with the sidebar a step darker still.
const DARK: &str = "
:root {
    --window-bg-color: #121212;
    --window-fg-color: #ecebe7;
    --view-bg-color: #121212;
    --view-fg-color: #ecebe7;
    --headerbar-bg-color: #121212;
    --headerbar-fg-color: #ecebe7;
    --headerbar-backdrop-color: #121212;
    --headerbar-border-color: #282828;
    --headerbar-shade-color: transparent;
    --sidebar-bg-color: #0b0b0b;
    --sidebar-fg-color: #ecebe7;
    --sidebar-backdrop-color: #0b0b0b;
    --sidebar-border-color: #282828;
    --sidebar-shade-color: transparent;
    --secondary-sidebar-bg-color: #0b0b0b;
    --card-bg-color: #1a1a1a;
    --card-fg-color: #ecebe7;
    --card-shade-color: transparent;
    --popover-bg-color: #1a1a1a;
    --popover-fg-color: #ecebe7;
    --dialog-bg-color: #161616;
    --dialog-fg-color: #ecebe7;
    --thumbnail-bg-color: #1e1e1e;
    --border-color: #282828;
    --shade-color: transparent;
}
";

/// Square corners and no drop shadows, everywhere. Application priority beats
/// the theme whatever its selector's specificity, so `*` is enough.
const SHAPE: &str = "
* { border-radius: 0; -gtk-icon-shadow: none; }
window, window.csd, dialog, popover > contents, toast, tooltip, .card,
button, entry, row, .osd { border-radius: 0; }
.card, popover > contents, toast, .osd, dialog.floating sheet, button.suggested-action {
    box-shadow: none;
}
popover > contents { border: 1px solid var(--border-color); }
toast { border: 1px solid var(--border-color); background-color: var(--popover-bg-color); color: var(--popover-fg-color); }
headerbar, .top-bar headerbar, toolbarview > .top-bar.raised,
window:not(.ssd-frame) > .titlebar:not(.flat) {
    box-shadow: inset 0 -1px var(--headerbar-border-color);
}
toolbarview > .bottom-bar.raised { box-shadow: inset 0 1px var(--border-color); }
/* The bar and the drawer are ruled off with one hard line, not floated on a
   soft shadow; the shading libadwaita puts at scroll edges and under sliding
   panes is a fade, so it goes too. */
bottom-sheet > sheet, bottom-sheet > sheet.bottom-bar { box-shadow: 0 -1px var(--border-color); }
bottom-sheet > sheet > outline { box-shadow: none; }
navigation-view > shadow, overlay-split-view > shadow, undershoot.top, undershoot.bottom {
    background: none;
    box-shadow: none;
}
entry {
    background-color: transparent;
    box-shadow: inset 0 0 0 1px var(--border-color);
}
entry:focus-within { box-shadow: inset 0 0 0 2px var(--accent-bg-color); outline: none; }
.navigation-sidebar > row { margin: 0; padding-left: 12px; }
.navigation-sidebar > row:hover { background-color: alpha(currentColor, 0.05); }
.navigation-sidebar > row:selected {
    background-color: alpha(currentColor, 0.08);
    box-shadow: inset 3px 0 var(--accent-bg-color);
}
gridview > child { padding: 6px; }
gridview > child:hover { background-color: alpha(currentColor, 0.05); }
gridview > child:selected { background-color: alpha(currentColor, 0.08); box-shadow: inset 0 -3px var(--accent-bg-color); }
.title-1 { font-weight: 800; letter-spacing: -0.02em; }
.title-2, .title-3, .title-4 { font-weight: 700; letter-spacing: -0.01em; }
.heading { font-weight: 700; }
.section-label { font-size: 0.75em; font-weight: 800; letter-spacing: 0.12em; }
.caption { letter-spacing: 0.01em; }
button.pill { padding: 8px 22px; font-weight: 700; }
";

/// The app's own parts.
const PARTS: &str = "
.favorite-star { color: #e0a800; }

/* The Now Playing bar: a solid strip ruled off from the content above it. */
.np-bar { background-color: var(--window-bg-color); }
.np-sheet { background-color: var(--window-bg-color); }
.np-row { padding: 10px 14px; }
.np-cover, .card { box-shadow: inset 0 0 0 1px alpha(currentColor, 0.08); }

/* The bar's progress line: square, edge to edge, on a hairline. */
.np-progress,
.np-progress > trough,
.np-progress > trough > progress {
    min-height: 2px;
    margin: 0;
    padding: 0;
}
.np-progress > trough { background-color: var(--border-color); }
.np-progress > trough > progress { background-color: var(--accent-bg-color); }

/* Transport: square buttons, and play as a solid accent block. */
.np-row button.circular { min-width: 34px; min-height: 34px; padding: 0; }
.np-row button.suggested-action { min-width: 40px; min-height: 40px; }

/* A scroller wrapping a `view` paints the view background; the window's own
   colour is the surface here. Same for a GridView. */
.plain-scroller, .plain-scroller > viewport { background: none; }
.tile-grid { padding: 12px; background: none; }

/* Dragging a row in a reorderable list. An inset rule rather than a border, so
   the row does not change height as the pointer crosses it. */
.drop-above { box-shadow: inset 0 2px 0 var(--accent-bg-color); }
.drop-below { box-shadow: inset 0 -2px 0 var(--accent-bg-color); }
.dragging { opacity: 0.35; }

.volume-osd { padding: 10px 18px; }

/* A button exactly as big as the 16px spinner it swaps with. */
.row-action { padding: 0; min-width: 16px; min-height: 16px; }

/* The empty artwork slot: a flat square with a hairline. */
.np-cover-empty {
    background-color: alpha(currentColor, 0.06);
    box-shadow: inset 0 0 0 1px alpha(currentColor, 0.12);
    color: alpha(currentColor, 0.45);
}

/* Two flat bars where the title and artist go. Static: nothing is loading. */
.np-skeleton { background-color: alpha(currentColor, 0.10); }
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stylesheet_is_flat() {
        let css = format!("{LIGHT}{DARK}{SHAPE}{PARTS}");
        assert!(!css.contains("gradient"), "a gradient crept back in");
        assert!(!css.contains("cross-fade"), "a fade crept back in");
        // An infinite animation never lets the frame clock stop (#126).
        assert!(!css.contains("animation") && !css.contains("keyframes"));
        // Every radius the sheet sets is zero.
        for rule in css.split("border-radius:").skip(1) {
            let value = rule.split(';').next().unwrap_or_default().trim();
            assert_eq!(value, "0", "a rounded corner: {value}");
        }
    }

    #[test]
    fn both_themes_set_the_same_surfaces() {
        let (light, dark) = (LIGHT, DARK);
        for var in [
            "--window-bg-color",
            "--view-bg-color",
            "--sidebar-bg-color",
            "--border-color",
        ] {
            assert!(
                light.contains(var) && dark.contains(var),
                "{var} is missing from a theme"
            );
        }
    }
}
