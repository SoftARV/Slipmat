// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Choosing and resetting the app icon, end to end, against throwaway XDG
//! directories — run in a child process so the environment is its own.

use std::path::Path;

use slipmat_core::{APP_ID, app_icon, paths};

const CHILD: &str = "SLIPMAT_APP_ICON_TEST_CHILD";
const ENTRY: &str = "[Desktop Entry]\nName=Slipmat\nIcon=dev.miguelrincon.Slipmat\nExec=slipmat\n";

fn picture(path: &Path, width: u32, height: u32) {
    image::RgbaImage::from_pixel(width, height, image::Rgba([200, 30, 30, 255]))
        .save(path)
        .unwrap();
}

fn user_entry() -> std::path::PathBuf {
    paths::data_home()
        .unwrap()
        .join("applications")
        .join(format!("{APP_ID}.desktop"))
}

fn child() {
    let home = paths::data_home().unwrap();
    let packaged = paths::data_dirs()[0].join("applications");
    std::fs::create_dir_all(&packaged).unwrap();
    std::fs::write(packaged.join(format!("{APP_ID}.desktop")), ENTRY).unwrap();

    let source = home.join("wide.png");
    std::fs::create_dir_all(&home).unwrap();
    picture(&source, 1200, 800);

    // A packaged entry gets a per-user override pointing at a square copy.
    let kept = app_icon::set(&source).unwrap();
    assert_eq!(image::image_dimensions(&kept).unwrap(), (512, 512));
    let text = std::fs::read_to_string(user_entry()).unwrap();
    assert!(text.contains(&format!("Icon={}\n", kept.display())), "{text}");

    // A second choice is a new path, and the old file is gone.
    std::thread::sleep(std::time::Duration::from_millis(5));
    let again = app_icon::set(&source).unwrap();
    assert_ne!(again, kept);
    assert!(!kept.exists());
    assert_eq!(app_icon::current(), Some(again));
    assert_eq!(app_icon::argb(64).unwrap().1.len(), 64 * 64 * 4);

    // Resetting deletes the override, so the packaged entry shows again.
    app_icon::reset().unwrap();
    assert!(!user_entry().exists());
    assert_eq!(app_icon::current(), None);

    // When the per-user entry *is* the install, it is restored in place.
    std::fs::remove_dir_all(&packaged).unwrap();
    std::fs::create_dir_all(user_entry().parent().unwrap()).unwrap();
    std::fs::write(user_entry(), ENTRY).unwrap();
    app_icon::set(&source).unwrap();
    app_icon::reset().unwrap();
    assert_eq!(std::fs::read_to_string(user_entry()).unwrap(), ENTRY);

    // Something that is not a picture is refused and changes nothing.
    let text = home.join("notes.txt");
    std::fs::write(&text, "not a picture").unwrap();
    assert!(app_icon::set(&text).is_err());
    assert_eq!(std::fs::read_to_string(user_entry()).unwrap(), ENTRY);
}

#[test]
fn choosing_and_resetting_the_icon_rewrites_only_what_it_made() {
    if std::env::var_os(CHILD).is_some() {
        child();
        return;
    }
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("system clock")
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "slipmat-app-icon-{}-{unique}",
        std::process::id()
    ));
    let status = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "choosing_and_resetting_the_icon_rewrites_only_what_it_made",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .env("HOME", root.join("home"))
        .env("XDG_CONFIG_HOME", root.join("config"))
        .env("XDG_DATA_HOME", root.join("data"))
        .env("XDG_DATA_DIRS", root.join("system"))
        .status()
        .expect("run isolated app icon test");
    let _ = std::fs::remove_dir_all(root);
    assert!(status.success());
}
