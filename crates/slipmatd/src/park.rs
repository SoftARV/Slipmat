// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! Putting the sidecar down while FairPlay plays.
//!
//! With the FairPlay backend the hidden Chromium decodes nothing: it is there
//! for the tokens it harvests from `music.apple.com`, and for the few writes
//! only MusicKit can make (removing from the library, un-favouriting, signing
//! out). Measured at about 350 MB PSS of a session's total, it is the largest
//! thing Slipmat holds, and once the tokens are in it is idle.
//!
//! So once FairPlay is ready and the sidecar has been sent nothing for
//! [`QUIET`], it is parked: the child exits, but unlike the idle stop the
//! stage, the tokens and the queue all stay as they are, because nothing that
//! is playing depends on it. A command meant for it while parked is held and
//! wakes it; the new child queues commands until MusicKit attaches, so they
//! are sent at once. It is also woken every [`REFRESH`], so the tokens never
//! age past what a running sidecar would have given — the developer token
//! lives about seventy days.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use slipmat_core::player::PlaybackBackend;
use slipmat_core::player::protocol::Command;

use slipmat_core::ipc::Stage;

use crate::serve::Daemon;

/// How long the sidecar must have been sent nothing before it goes.
const QUIET: Duration = Duration::from_secs(120);
/// How long it may stay parked before it is woken for fresh tokens.
const REFRESH: Duration = Duration::from_secs(6 * 60 * 60);
const CHECK: Duration = Duration::from_secs(30);

pub struct Parking {
    since: Cell<Option<Instant>>,
    last_sent: Cell<Instant>,
    held: RefCell<Vec<Command>>,
}

impl Default for Parking {
    fn default() -> Self {
        Self {
            since: Cell::new(None),
            last_sent: Cell::new(Instant::now()),
            held: RefCell::default(),
        }
    }
}

impl Parking {
    pub fn is_parked(&self) -> bool {
        self.since.get().is_some()
    }

    /// Something went to the sidecar, so it is not idle.
    pub fn sent(&self) {
        self.last_sent.set(Instant::now());
    }

    /// Keep `cmd` for the sidecar that waking is about to start.
    pub fn hold(&self, cmd: Command) {
        self.held.borrow_mut().push(cmd);
    }

    /// The commands held while parked, for the sidecar that just started.
    pub fn unpark(&self) -> Vec<Command> {
        self.since.set(None);
        self.last_sent.set(Instant::now());
        self.held.take()
    }

    /// Parked again after a start that failed, keeping what was held.
    pub fn repark(&self) {
        self.since.set(Some(Instant::now()));
    }
}

/// Whether nothing would notice the sidecar going now.
fn parkable(daemon: &Daemon) -> bool {
    if daemon.playback_backend != PlaybackBackend::FairPlay
        || daemon.parking.last_sent.get().elapsed() < QUIET
        || daemon.sidecar.borrow().is_none()
    {
        return false;
    }
    if !daemon
        .fairplay
        .borrow()
        .as_ref()
        .is_some_and(|fp| fp.is_ready())
    {
        return false;
    }
    let model = daemon.model.borrow();
    model.stage == Stage::Ready
        && model
            .tokens
            .as_ref()
            .is_some_and(|t| t.authorized && t.music_user_token.is_some())
}

pub fn start(daemon: &Rc<Daemon>) {
    let daemon = daemon.clone();
    tokio::task::spawn_local(async move {
        loop {
            tokio::time::sleep(CHECK).await;
            if let Some(since) = daemon.parking.since.get() {
                if since.elapsed() >= REFRESH {
                    tracing::info!("waking the parked sidecar for fresh tokens");
                    daemon.wake.notify_one();
                }
                continue;
            }
            if parkable(&daemon) {
                tracing::info!("FairPlay is playing on its own — parking the sidecar");
                daemon.parking.since.set(Some(Instant::now()));
                // Dropping the handle closes the child's stdin, which is the
                // shutdown signal `main.js` waits on.
                daemon.sidecar.borrow_mut().take();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_held_while_parked_is_handed_over_once() {
        let parking = Parking::default();
        parking.repark();
        assert!(parking.is_parked());
        parking.hold(Command::SignOut);
        assert_eq!(parking.unpark().len(), 1);
        assert!(!parking.is_parked());
        assert!(parking.unpark().is_empty());
    }
}
