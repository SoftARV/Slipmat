// SPDX-FileCopyrightText: 2026 Miguel Rincon
// SPDX-License-Identifier: GPL-3.0-or-later

//! The line to the daemon, on plain threads.
//!
//! gpui brings its own executor and no tokio, so the socket is read and
//! written by two ordinary threads: blocking I/O on a thread costs nothing
//! here, and it keeps a second async runtime out of the window's process.
//! Events reach the UI through an unbounded channel the window awaits.
//!
//! As with the terminal client, the connection is a stream and nothing is
//! paired: an answer arrives as an event like any other.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::mpsc;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use slipmat_core::ipc::{Event, Request};

/// Sends requests. Cheap to clone; the writer thread owns the socket.
#[derive(Clone)]
pub struct Link(mpsc::Sender<Request>);

impl Link {
    pub fn send(&self, request: Request) {
        // A closed channel means the connection is gone, which the event
        // stream reports on its own.
        let _ = self.0.send(request);
    }
}

pub enum Incoming {
    Event(Box<Event>),
    /// The connection ended, with why. Always last.
    Lost(String),
}

/// Where `slipmatd` is: beside this binary, true of an install and of
/// `cargo build` alike.
fn daemon_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("slipmatd")))
        .unwrap_or_else(|| PathBuf::from("slipmatd"))
}

/// Connect — starting a daemon if none is listening — and stream its events.
/// Returns at once; the connection is made on the reader thread, and a
/// failure to make it arrives as `Lost`.
pub fn connect() -> (Link, UnboundedReceiver<Incoming>) {
    let (out_tx, out_rx) = mpsc::channel::<Request>();
    let (in_tx, in_rx) = unbounded();
    std::thread::Builder::new()
        .name("slipmatd-link".into())
        .spawn(move || run(out_rx, in_tx))
        .ok();
    let link = Link(out_tx);
    // Subscribed first, then asked for everything that is only broadcast when
    // it changes: a window opening on a daemon that has been ready for an hour
    // would otherwise draw its startup state for ever.
    for request in [
        Request::Subscribe,
        // A window, so the tray's "show" brings this one forward instead of
        // starting another.
        Request::Window,
        Request::Stage,
        Request::Snapshot,
        Request::Queue,
        Request::Lyrics,
        Request::Account,
        Request::EditablePlaylists,
    ] {
        link.send(request);
    }
    (link, in_rx)
}

fn run(out_rx: mpsc::Receiver<Request>, in_tx: UnboundedSender<Incoming>) {
    let lost = |why: String| {
        let _ = in_tx.unbounded_send(Incoming::Lost(why));
    };
    let stream = match slipmat_core::ipc::connect_or_spawn(&daemon_path()) {
        Ok(stream) => stream,
        Err(err) => return lost(format!("cannot reach slipmatd: {err}")),
    };
    let mut writer = match stream.try_clone() {
        Ok(writer) => writer,
        Err(err) => return lost(err.to_string()),
    };
    std::thread::Builder::new()
        .name("slipmatd-writer".into())
        .spawn(move || {
            for request in out_rx {
                let Ok(mut line) = serde_json::to_vec(&request) else {
                    continue;
                };
                line.push(b'\n');
                if writer.write_all(&line).is_err() {
                    break;
                }
            }
        })
        .ok();

    for line in BufReader::new(stream).lines() {
        let message = match line {
            Ok(line) => match serde_json::from_str::<Event>(&line) {
                Ok(event) => Incoming::Event(Box::new(event)),
                // Loudly, per rule 4: this build and the daemon's `ipc.rs`
                // disagree, which a retry will not fix.
                Err(err) => Incoming::Lost(format!("cannot read the daemon: {err}")),
            },
            Err(err) => Incoming::Lost(err.to_string()),
        };
        let last = matches!(message, Incoming::Lost(_));
        if in_tx.unbounded_send(message).is_err() || last {
            return;
        }
    }
    lost("the daemon closed the connection".into());
}
