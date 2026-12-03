// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! One window at a time.
//!
//! Two windows on one daemon are two remote controls for one player, each
//! with its own idea of where you are, and a launcher clicked twice is not a
//! request for that. The first launch holds an advisory lock for as long as it
//! runs; a later one finds it held, asks the daemon to bring the window
//! forward, and leaves. The kernel drops the lock when the process ends, so a
//! crash cannot leave a stale one behind the way a pid file would.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;

use slipmat_core::ipc::Request;

pub enum Claim {
    /// This is the window. Keep the file alive: dropping it frees the lock.
    First(Option<File>),
    /// Another is open, and has been asked to come forward.
    Raised,
}

pub fn claim() -> Claim {
    // No runtime directory, or a lock that cannot be taken for some other
    // reason: open the window anyway. A second window is a nuisance; no
    // window at all would be a bug.
    let Some(path) =
        slipmat_core::ipc::socket_path().map(|s| s.with_file_name("slipmat-gpui.lock"))
    else {
        return Claim::First(None);
    };
    let Ok(file) = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
    else {
        return Claim::First(None);
    };
    match file.try_lock() {
        Ok(()) => Claim::First(Some(file)),
        Err(TryLockError::WouldBlock) => {
            raise_the_other();
            Claim::Raised
        }
        Err(TryLockError::Error(_)) => Claim::First(None),
    }
}

/// Ask the daemon to bring the open window forward. Best effort: if it
/// cannot be reached, the window that holds the lock is still open.
fn raise_the_other() {
    let Some(path) = slipmat_core::ipc::socket_path() else {
        return;
    };
    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(path) else {
        return;
    };
    if let Ok(mut line) = serde_json::to_vec(&Request::Raise) {
        line.push(b'\n');
        let _ = stream.write_all(&line);
    }
}
