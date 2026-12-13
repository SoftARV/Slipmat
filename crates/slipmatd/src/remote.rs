// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Running `slipmat-remote`, the LAN remote, when `remote=on` is chosen.
//!
//! **A child, not a module.** It opens a port on the network, so it stays a
//! separate process that can fail without the music failing; the daemon only
//! starts it, restarts it, and takes it down on the way out.
//!
//! **Its stdin is the leash.** The child exits when stdin closes, and only
//! this process holds the other end — so however the daemon leaves, a crash
//! or a `SIGKILL` included, the remote goes with it rather than holding the
//! port for a daemon that is not there.

use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// Shortest and longest wait before starting it again.
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LAST_RETRY: Duration = Duration::from_secs(60);
/// A run this long was healthy, so the next failure starts the backoff over.
const HEALTHY: Duration = Duration::from_secs(60);

pub fn start() {
    if !crate::prefs::remote() {
        tracing::info!("LAN remote is turned off (remote=on in slipmatd.ini)");
        return;
    }
    let Some(exe) = locate() else {
        tracing::warn!("remote=on, but slipmat-remote is not installed beside slipmatd");
        return;
    };
    tokio::task::spawn_local(supervise(exe));
}

/// Beside this binary: true of an install and of `target/`.
fn locate() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let beside = exe.parent()?.join("slipmat-remote");
    beside.is_file().then_some(beside)
}

async fn supervise(exe: PathBuf) {
    let mut retry = FIRST_RETRY;
    loop {
        let started = Instant::now();
        let spawned = tokio::process::Command::new(&exe)
            .arg("--leashed")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn();
        match spawned {
            Ok(mut child) => {
                tracing::info!(pid = child.id(), "LAN remote started");
                // Held, not used: dropping it is what tells the child to go.
                let _leash = child.stdin.take();
                match child.wait().await {
                    Ok(status) => tracing::warn!(%status, "LAN remote exited"),
                    Err(err) => tracing::warn!(?err, "LAN remote lost"),
                }
            }
            Err(err) => tracing::warn!(?err, exe = %exe.display(), "LAN remote did not start"),
        }
        if started.elapsed() >= HEALTHY {
            retry = FIRST_RETRY;
        }
        tokio::time::sleep(retry).await;
        retry = (retry * 2).min(LAST_RETRY);
    }
}
