// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Load only the Vulkan drivers for the GPUs this machine has.
//!
//! The Vulkan loader opens every installed driver to ask what it can drive,
//! and Mesa's AMD driver brings libLLVM with it: 80 MB resident for the life
//! of the window on a machine with no AMD card at all. The cards present are
//! named in sysfs, so the loader is told to select only their drivers.
//! Nothing is chosen when the user already chose, or when no card is found.

use std::collections::BTreeSet;

const CHOSEN: &[&str] = &[
    "VK_LOADER_DRIVERS_SELECT",
    "VK_DRIVER_FILES",
    "VK_ICD_FILENAMES",
];

pub fn select_present_drivers() {
    if CHOSEN.iter().any(|v| std::env::var_os(v).is_some()) {
        return;
    }
    let Some(select) = drivers_for(&vendors()) else {
        return;
    };
    // SAFETY: called first in `main`, before gpui or anything else has
    // started a thread that could read the environment concurrently.
    unsafe { std::env::set_var("VK_LOADER_DRIVERS_SELECT", select) };
}

fn vendors() -> BTreeSet<String> {
    let Ok(cards) = std::fs::read_dir("/sys/class/drm") else {
        return BTreeSet::new();
    };
    cards
        .flatten()
        .filter_map(|card| std::fs::read_to_string(card.path().join("device/vendor")).ok())
        .map(|v| v.trim().to_ascii_lowercase())
        .collect()
}

/// The loader's glob list for these PCI vendors, or `None` when any of them
/// is one this does not know, so an unknown card is never left driverless.
fn drivers_for(vendors: &BTreeSet<String>) -> Option<String> {
    if vendors.is_empty() {
        return None;
    }
    let globs = vendors
        .iter()
        .map(|v| match v.as_str() {
            "0x10de" => Some("*nvidia*"),
            "0x1002" => Some("*radeon*"),
            "0x8086" => Some("*intel*"),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    Some(globs.join(","))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn only_the_cards_present_are_selected() {
        assert_eq!(drivers_for(&set(&["0x10de"])).as_deref(), Some("*nvidia*"));
        assert_eq!(
            drivers_for(&set(&["0x10de", "0x8086"])).as_deref(),
            Some("*nvidia*,*intel*")
        );
    }

    #[test]
    fn an_unknown_card_or_none_leaves_the_loader_alone() {
        assert_eq!(drivers_for(&set(&[])), None);
        assert_eq!(drivers_for(&set(&["0x10de", "0x1af4"])), None);
    }
}
